//! Đồng bộ chỉ mục tìm kiếm mặc định (database) chịu được việc thật: hai job cùng bản ghi chạy chồng nhau không để
//! lại bản cũ, nguồn trả trùng dòng không làm hỏng cả lô, giá trị lọc dài khớp chính tài liệu của nó, chữ quá dài
//! hay tên quá dài bị báo như nhau trên SQLite và Postgres.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::search::{
    SearchDoc, SearchIndex, SearchKind, SearchRequest, SearchSource,
};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use tokio::sync::Notify;
use uuid::Uuid;

const READ: Permission = Permission::new("shop.read", "See the shop.").scoped();
const KIND: &str = "shop.product";

/// Nguồn trong bộ nhớ. `hold`: lần nạp kế tiếp dừng lại sau khi đọc (báo `loaded`, chờ `resume`) — như một job
/// đã đọc bản cũ rồi bị chậm trước khi ghi.
#[derive(Default)]
struct Products {
    rows: Mutex<BTreeMap<Uuid, SearchDoc>>,
    hold: Mutex<Option<Arc<(Notify, Notify)>>>,
}

#[async_trait::async_trait]
impl SearchSource for Products {
    async fn load(&self, _: &TenantContext, ids: &[Uuid]) -> Result<Vec<SearchDoc>, Error> {
        let docs: Vec<SearchDoc> = {
            let rows = self.rows.lock().unwrap();
            ids.iter().filter_map(|id| rows.get(id).cloned()).collect()
        };
        let hold = self.hold.lock().unwrap().take();
        if let Some(hold) = hold {
            hold.0.notify_one();
            hold.1.notified().await;
        }
        Ok(docs)
    }

    async fn scan(
        &self,
        _: &TenantContext,
        _: Option<Uuid>,
        _: u64,
    ) -> Result<Vec<SearchDoc>, Error> {
        Ok(Vec::new())
    }
}

struct Shop(Arc<Products>);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let kind = SearchKind::new(KIND).field("name", 10).filter("code").permission(READ);
        context.search_documents(kind, self.0.clone())
    }
}

fn product(id: Uuid, name: &str) -> SearchDoc {
    SearchDoc::new(KIND, id, root_of(DEFAULT_TENANT)).field("name", name)
}

async fn app(test: &TestDatabase, products: &Arc<Products>) -> (TestApp, SearchIndex) {
    let app = TestApp::builder(test).module(Shop(products.clone())).build().await.unwrap();
    let index = app.modules().api::<SearchIndex>().unwrap();
    (app, index.as_ref().clone())
}

async fn found(index: &SearchIndex, tenant: &TenantContext, text: &str) -> Vec<String> {
    let request = SearchRequest::new(KIND, text, PageRequest::first(20, Order::Asc));
    let admin = Principal::with_all_permissions(Uuid::now_v7());
    let hits = index.search(tenant, Some(&admin), request).await.unwrap();
    hits.data.iter().map(|hit| hit.fields["name"].clone()).collect()
}

#[tokio::test]
async fn hai_job_chong_nhau_khong_de_lai_ban_cu() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        products.rows.lock().unwrap().insert(id, product(id, "Bản cũ"));

        // Job 1 đọc "Bản cũ" rồi chậm lại.
        let hold = Arc::new((Notify::new(), Notify::new()));
        *products.hold.lock().unwrap() = Some(hold.clone());
        let first = {
            let (index, tenant) = (index.clone(), tenant.clone());
            tokio::spawn(async move { index.sync(&tenant, KIND, &[id]).await })
        };
        hold.0.notified().await;
        // Bản ghi đổi; job 2 chạy trọn.
        products.rows.lock().unwrap().insert(id, product(id, "Bản mới"));
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        // Job 1 ghi muộn.
        hold.1.notify_one();
        first.await.unwrap().unwrap();

        assert_eq!(found(&index, &tenant, "mới").await, ["Bản mới"]);
        assert!(
            found(&index, &tenant, "cũ").await.is_empty(),
            "the stale version stays in the index"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trung_tai_lieu_gia_tri_loc_dai_va_gioi_han() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let backend = index.backend().unwrap();

        // Cùng `(kind, id)` hai lần trong một lần ghi: giữ bản sau, không vi phạm khoá chính.
        let id = Uuid::now_v7();
        backend.index(&tenant, &[product(id, "Một"), product(id, "Hai")]).await.unwrap();
        assert_eq!(found(&index, &tenant, "").await, ["Hai"]);

        // Giá trị lọc dài hơn cột (200): khớp đúng tài liệu của nó khi tìm bằng chính giá trị đó.
        let code = "x".repeat(250);
        let other = Uuid::now_v7();
        backend
            .index(&tenant, &[product(other, "Có mã").filter("code", code.as_str())])
            .await
            .unwrap();
        let mut request = SearchRequest::new(KIND, "", PageRequest::first(20, Order::Asc));
        request.filters.insert("code".to_owned(), code);
        let admin = Principal::with_all_permissions(Uuid::now_v7());
        let hits = index.search(&tenant, Some(&admin), request).await.unwrap();
        assert_eq!(hits.data.len(), 1);
        assert_eq!(hits.data[0].id, other);

        // `locale` dài hơn cột (16): lỗi rõ trên cả hai database (Postgres từng hỏng, SQLite thì lưu).
        let long = product(Uuid::now_v7(), "Dài").locale("zh-Hant-TW-u-ca-chinese");
        assert!(backend.index(&tenant, &[long]).await.is_err());

        // Chữ tìm quá dài: lỗi đầu vào, không tới database.
        let request = SearchRequest::new(KIND, "a".repeat(201), PageRequest::first(20, Order::Asc));
        let error = index.search(&tenant, Some(&admin), request).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
    })
    .await
    .unwrap();
}
