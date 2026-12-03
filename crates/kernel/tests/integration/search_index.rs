//! Bộ máy tìm kiếm thay được (bước 40 P7): chỉ mục mặc định trong database xếp khớp đúng dấu
//! trước, không lộ sang khách khác, lọc theo phạm vi nút trong bộ máy, bản ghi xoá thì biến khỏi kết
//! quả, job đồng bộ chịu chạy lại, và bộ máy giả thay được mà module không sửa gì. Cả hai database.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Grant, Permission, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::pagination::{Order, Page, PageQuery, PageRequest, Pagination};
use autoxide_kernel::search::{
    SearchBackend, SearchDoc, SearchHit, SearchHits, SearchIndex, SearchKind, SearchRequest,
    SearchSource,
};
use autoxide_kernel::tenancy::{DEFAULT_TENANT, OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.").scoped();
const KIND: &str = "shop.product";

/// Nguồn tài liệu của module mẫu: bản ghi giữ trong bộ nhớ, theo khách.
#[derive(Default)]
struct Products {
    rows: Mutex<BTreeMap<(Uuid, Uuid), SearchDoc>>,
}

impl Products {
    fn put(&self, tenant: &TenantContext, doc: SearchDoc) {
        self.rows.lock().unwrap().insert((tenant.id().as_uuid(), doc.id), doc);
    }

    fn delete(&self, tenant: &TenantContext, id: Uuid) {
        self.rows.lock().unwrap().remove(&(tenant.id().as_uuid(), id));
    }
}

#[async_trait::async_trait]
impl SearchSource for Products {
    async fn load(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<SearchDoc>, Error> {
        let rows = self.rows.lock().unwrap();
        Ok(ids.iter().filter_map(|id| rows.get(&(tenant.id().as_uuid(), *id)).cloned()).collect())
    }

    async fn scan(
        &self,
        tenant: &TenantContext,
        after: Option<Uuid>,
        limit: u64,
    ) -> Result<Vec<SearchDoc>, Error> {
        let rows = self.rows.lock().unwrap();
        Ok(rows
            .iter()
            .filter(|((owner, id), _)| {
                *owner == tenant.id().as_uuid() && after.is_none_or(|after| *id > after)
            })
            .map(|(_, doc)| doc.clone())
            .take(usize::try_from(limit).unwrap())
            .collect())
    }
}

/// Module mẫu: khai loại `shop.product`; không biết bộ máy nào đang chạy.
struct Shop(Arc<Products>);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let kind = SearchKind::new(KIND)
            .field("name", 10)
            .field("description", 1)
            .filter("status")
            .permission(SHOP_READ);
        context.search_documents(kind, self.0.clone())
    }
}

/// Bộ máy giả: giữ tài liệu trong bộ nhớ, ghi lại mọi lần gọi.
#[derive(Default)]
struct FakeBackend {
    docs: Mutex<BTreeMap<Uuid, SearchDoc>>,
    queries: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl SearchBackend for FakeBackend {
    async fn index(&self, _: &TenantContext, docs: &[SearchDoc]) -> Result<(), Error> {
        let mut stored = self.docs.lock().unwrap();
        for doc in docs {
            stored.insert(doc.id, doc.clone());
        }
        Ok(())
    }

    async fn remove(&self, _: &TenantContext, _: &str, ids: &[Uuid]) -> Result<(), Error> {
        let mut stored = self.docs.lock().unwrap();
        for id in ids {
            stored.remove(id);
        }
        Ok(())
    }

    async fn clear(&self, _: &TenantContext, _: &str) -> Result<(), Error> {
        self.docs.lock().unwrap().clear();
        Ok(())
    }

    async fn query(
        &self,
        _: &TenantContext,
        _: &SearchKind,
        request: &SearchRequest,
    ) -> Result<SearchHits, Error> {
        self.queries.lock().unwrap().push(request.text.clone());
        let data = self
            .docs
            .lock()
            .unwrap()
            .values()
            .map(|doc| {
                SearchHit::new(
                    doc.kind.clone(),
                    doc.id,
                    doc.org_id,
                    doc.locale.clone(),
                    doc.fields.clone(),
                )
            })
            .collect();
        Ok(Page { data, pagination: Pagination::new(request.page.limit(), None) })
    }
}

struct FakeSearch(Arc<FakeBackend>);

impl Module for FakeSearch {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakesearch", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.search_backend("fake", self.0.clone())
    }
}

fn product(id: Uuid, org: OrgId, name: &str, description: &str) -> SearchDoc {
    SearchDoc::new(KIND, id, org)
        .locale("vi")
        .field("name", name)
        .field("description", description)
        .filter("status", "active")
}

fn request(text: &str) -> SearchRequest {
    SearchRequest::new(KIND, text, PageRequest::first(20, Order::Asc))
}

fn admin() -> Principal {
    Principal::with_all_permissions(Uuid::now_v7())
}

fn names(hits: &SearchHits) -> Vec<String> {
    hits.data.iter().map(|hit| hit.fields["name"].clone()).collect()
}

async fn app(test: &TestDatabase, products: &Arc<Products>) -> (TestApp, SearchIndex) {
    let app = TestApp::builder(test).module(Shop(products.clone())).build().await.unwrap();
    let index = app.modules().api::<SearchIndex>().unwrap();
    (app, index.as_ref().clone())
}

#[tokio::test]
async fn tim_khong_dau_dung_dau_xep_truoc() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let root = root_of(DEFAULT_TENANT);
        let (oil, strawberry, note) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        products.put(&tenant, product(strawberry, root, "Dâu tây Đà Lạt", "Trái cây"));
        products.put(&tenant, product(note, root, "Chảo chống dính", "Dùng ít dầu"));
        products.put(&tenant, product(oil, root, "Dầu ăn", "Chai 1 lít"));
        index.sync(&tenant, KIND, &[oil, strawberry, note]).await.unwrap();

        // Đúng dấu ở tên trước, rồi đúng dấu ở mô tả, rồi không dấu.
        let hits = index.search(&tenant, Some(&admin()), request("dầu")).await.unwrap();
        assert_eq!(names(&hits), ["Dầu ăn", "Chảo chống dính", "Dâu tây Đà Lạt"]);
        let hits = index.search(&tenant, Some(&admin()), request("da lat")).await.unwrap();
        assert_eq!(names(&hits), ["Dâu tây Đà Lạt"]);
        // Bộ lọc đã khai; bộ lọc lạ bị từ chối.
        let mut filtered = request("");
        filtered.filters.insert("status".to_owned(), "archived".to_owned());
        assert!(index.search(&tenant, Some(&admin()), filtered).await.unwrap().data.is_empty());
        let mut unknown = request("");
        unknown.filters.insert("price".to_owned(), "1".to_owned());
        let error = index.search(&tenant, Some(&admin()), unknown).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Trang theo con trỏ không lặp, không sót.
        let mut first = request("d");
        first.page = PageRequest::first(2, Order::Asc);
        let page = index.search(&tenant, Some(&admin()), first).await.unwrap();
        assert_eq!(page.data.len(), 2);
        let cursor = page.pagination.next_cursor.clone().unwrap();
        let mut next = request("d");
        let query = PageQuery::new(Some("2".to_owned()), Some(cursor), None);
        next.page = PageRequest::try_from(query).unwrap();
        let rest = index.search(&tenant, Some(&admin()), next).await.unwrap();
        assert_eq!(rest.data.len(), 1);
        // Không có permission: từ chối.
        let nobody = Principal::new(Uuid::now_v7(), Vec::<String>::new());
        let error = index.search(&tenant, Some(&nobody), request("dầu")).await.unwrap_err();
        assert_eq!(error.code(), "permission_denied");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ket_qua_khong_lo_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .module(Shop(products.clone()))
            .build()
            .await
            .unwrap();
        let index = app.modules().api::<SearchIndex>().unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let id = Uuid::now_v7();
        products.put(&a, product(id, root_of(a.id()), "Dầu ăn", ""));
        index.sync(&a, KIND, &[id]).await.unwrap();
        // Đồng bộ ở khách `b` không thấy bản ghi của `a` (nguồn theo khách): không đưa gì vào.
        index.sync(&b, KIND, &[id]).await.unwrap();
        let in_a = index.search(&a, Some(&admin()), request("dầu")).await.unwrap();
        assert_eq!(in_a.data.len(), 1);
        let in_b = index.search(&b, Some(&admin()), request("dầu")).await.unwrap();
        assert!(in_b.data.is_empty());
        assert_eq!(index.rebuild(&b, None).await.unwrap(), 0);
        assert_eq!(index.search(&a, Some(&admin()), request("")).await.unwrap().data.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ket_qua_loc_theo_pham_vi_nut() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        // Cây: gốc → A, B; A → A1.
        let transaction = tenant.database().begin_write().await.unwrap();
        let root = OrgTree::insert_root(
            &autoxide_kernel::db::executor_for_tests(&transaction),
            DEFAULT_TENANT,
        )
        .await
        .unwrap();
        let (a, b, a1) = (
            OrgId::from_uuid(Uuid::now_v7()),
            OrgId::from_uuid(Uuid::now_v7()),
            OrgId::from_uuid(Uuid::now_v7()),
        );
        OrgTree::insert(
            &autoxide_kernel::db::executor_for_tests(&transaction),
            DEFAULT_TENANT,
            a,
            root,
            8,
        )
        .await
        .unwrap();
        OrgTree::insert(
            &autoxide_kernel::db::executor_for_tests(&transaction),
            DEFAULT_TENANT,
            b,
            root,
            8,
        )
        .await
        .unwrap();
        OrgTree::insert(
            &autoxide_kernel::db::executor_for_tests(&transaction),
            DEFAULT_TENANT,
            a1,
            a,
            8,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        let mut ids = Vec::new();
        for (org, name) in [(a, "Hàng A"), (a1, "Hàng A1"), (b, "Hàng B")] {
            let id = Uuid::now_v7();
            products.put(&tenant, product(id, org, name, ""));
            ids.push(id);
        }
        index.sync(&tenant, KIND, &ids).await.unwrap();
        let member = |org: OrgId, scope: Scope| {
            Principal::with_grants(
                Uuid::now_v7(),
                [(SHOP_READ.name().to_owned(), Grant::new(org, scope))],
            )
        };
        let principal = member(a, Scope::Subtree);
        let subtree = index.search(&tenant, Some(&principal), request("hàng")).await.unwrap();
        assert_eq!(names(&subtree), ["Hàng A", "Hàng A1"]);
        let principal = member(a, Scope::Unit);
        let unit = index.search(&tenant, Some(&principal), request("hàng")).await.unwrap();
        assert_eq!(names(&unit), ["Hàng A"]);
        let principal = member(b, Scope::Subtree);
        let sibling = index.search(&tenant, Some(&principal), request("hàng")).await.unwrap();
        assert_eq!(names(&sibling), ["Hàng B"]);
        let everything = index.search(&tenant, Some(&admin()), request("hàng")).await.unwrap();
        assert_eq!(everything.data.len(), 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_ban_ghi_thi_bien_khoi_ket_qua() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        products.put(&tenant, product(id, root_of(DEFAULT_TENANT), "Dầu ăn", ""));
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        assert_eq!(
            index.search(&tenant, Some(&admin()), request("dầu")).await.unwrap().data.len(),
            1
        );
        products.delete(&tenant, id);
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        assert!(
            index.search(&tenant, Some(&admin()), request("dầu")).await.unwrap().data.is_empty()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_bo_chiu_nhan_lai_event() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        products.put(&tenant, product(id, root_of(DEFAULT_TENANT), "Dầu ăn", "Chai 1 lít"));
        // Module xếp việc đồng bộ trong transaction của thay đổi; worker chạy sau commit.
        let transaction = tenant.database().begin_write().await.unwrap();
        index
            .enqueue(&autoxide_kernel::db::executor_for_tests(&transaction), &tenant, KIND, &[id])
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(
            index.search(&tenant, Some(&admin()), request("dầu")).await.unwrap().data.len(),
            1
        );
        // Nhận lại cùng việc (job chạy lại): không trùng, cùng kết quả.
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        let hits = index.search(&tenant, Some(&admin()), request("")).await.unwrap();
        assert_eq!(names(&hits), ["Dầu ăn"]);
        // Dựng lại chỉ mục cho cùng kết quả.
        assert_eq!(index.rebuild(&tenant, Some(KIND)).await.unwrap(), 1);
        assert_eq!(index.search(&tenant, Some(&admin()), request("")).await.unwrap().data.len(), 1);
        let error = index.rebuild(&tenant, Some("shop.unknown")).await.unwrap_err();
        assert_eq!(error.code(), "kernel.search_kind_unknown");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn backend_gia_thay_duoc_khong_sua_module() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let fake = Arc::new(FakeBackend::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SEARCH_BACKEND", "fake")
            .module(FakeSearch(fake.clone()))
            .module(Shop(products.clone()))
            .build()
            .await
            .unwrap();
        let index = app.modules().api::<SearchIndex>().unwrap();
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        products.put(&tenant, product(id, root_of(DEFAULT_TENANT), "Dầu ăn", ""));
        index.sync(&tenant, KIND, &[id]).await.unwrap();
        assert!(fake.docs.lock().unwrap().contains_key(&id));
        let hits = index.search(&tenant, Some(&admin()), request("dầu")).await.unwrap();
        assert_eq!(names(&hits), ["Dầu ăn"]);
        assert_eq!(fake.queries.lock().unwrap().as_slice(), ["dầu"]);
        // Bảng của bộ máy mặc định không được dùng.
        let unused = app.modules().api::<SearchIndex>().unwrap();
        assert_eq!(unused.configured(), "fake");
    })
    .await
    .unwrap();
}

/// Chỉ mục "chứa" (FTS5 trigram trên SQLite, `pg_trgm` trên Postgres) chỉ thu hẹp: kết quả giống hệt `LIKE`
/// — có dấu / không dấu, chuỗi con giữa từ, ký tự đặc biệt của FTS5 và của `LIKE`, chuỗi ngắn dưới 3 ký tự,
/// sửa rồi đồng bộ lại, xoá — và không lộ sang khách khác dùng chung database (bảng chỉ mục chung mọi khách).
#[tokio::test]
async fn chi_muc_chua_cho_cung_ket_qua_nhu_like() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .module(Shop(products.clone()))
            .build()
            .await
            .unwrap();
        let index = app.modules().api::<SearchIndex>().unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        // 1 000 dòng đệm đầu tiên ở mỗi khách: khách "lớn" và mẫu chọn đường (1 000 dòng đầu) không chứa chữ cần
        // tìm, nên mọi câu tìm dưới đây (trừ chuỗi ngắn) đi qua chỉ mục — FTS5 trên SQLite, GIN trên Postgres — với
        // hai khách dùng chung bảng chỉ mục.
        for tenant in [&a, &b] {
            let padding: Vec<Uuid> = (0..1000).map(|_| Uuid::now_v7()).collect();
            for (row, id) in padding.iter().enumerate() {
                products.put(tenant, product(*id, root_of(tenant.id()), &format!("Đệm {row}"), ""));
            }
            for chunk in padding.chunks(250) {
                index.sync(tenant, KIND, chunk).await.unwrap();
            }
        }
        let ids: Vec<Uuid> = (0..6).map(|_| Uuid::now_v7()).collect();
        let rows = [
            ("Cà phê sữa đá", "Đậm đà"),
            ("Ca phe muoi", "Không dấu"),
            ("Mã a_b-1", "50% giảm"),
            (r#"Hộp "quà" Tết"#, "OR NEAR AND *"),
            ("Trà đào", "Mát lạnh"),
            ("Bánh mì", "Nóng giòn"),
        ];
        for (id, (name, description)) in ids.iter().zip(rows) {
            products.put(&a, product(*id, root_of(a.id()), name, description));
        }
        index.sync(&a, KIND, &ids).await.unwrap();
        // Khách `b` cùng database có tài liệu cùng chữ: không lọt sang `a` và ngược lại.
        let other = Uuid::now_v7();
        products.put(&b, product(other, root_of(b.id()), "Cà phê của b", ""));
        index.sync(&b, KIND, &[other]).await.unwrap();

        let search = async |tenant: &TenantContext, text: &str| {
            names(&index.search(tenant, Some(&admin()), request(text)).await.unwrap())
        };
        assert_eq!(search(&a, "phê").await, ["Cà phê sữa đá", "Ca phe muoi"]);
        assert_eq!(search(&a, "ca phe").await, ["Ca phe muoi", "Cà phê sữa đá"]);
        assert_eq!(search(&a, "CÀ PHÊ").await, ["Cà phê sữa đá", "Ca phe muoi"]);
        assert_eq!(search(&a, "oi").await, ["Ca phe muoi"], "chuỗi ngắn: quét như cũ");
        assert_eq!(search(&a, "a_b").await, ["Mã a_b-1"], "`_` không phải ký tự đại diện");
        assert_eq!(search(&a, "50%").await, ["Mã a_b-1"]);
        assert!(search(&a, "5%0").await.is_empty());
        assert_eq!(
            search(&a, r#""quà""#).await,
            [r#"Hộp "quà" Tết"#],
            "ngoặc kép không vỡ cú pháp FTS5"
        );
        assert_eq!(search(&a, "or near").await, [r#"Hộp "quà" Tết"#]);
        assert_eq!(
            search(&a, "ánh mì nóng").await,
            Vec::<String>::new(),
            "tên và mô tả là hai dòng"
        );
        assert_eq!(search(&a, "nóng giòn").await, ["Bánh mì"]);
        assert_eq!(search(&b, "phê").await, ["Cà phê của b"]);
        assert!(search(&b, "trà").await.is_empty());

        // Đi qua chỉ mục (ít dòng khớp) vẫn đúng trang, `total`, bộ lọc đã khai.
        let mut paged = request("phe");
        paged.filters.insert("status".to_owned(), "active".to_owned());
        paged.page = PageRequest::try_from(
            PageQuery::new(Some("1".to_owned()), None, Some("asc".to_owned())).with_count(true),
        )
        .unwrap();
        let first = index.search(&a, Some(&admin()), paged.clone()).await.unwrap();
        assert_eq!(first.pagination.total, Some(2));
        assert_eq!(names(&first), ["Ca phe muoi"]);
        let cursor = first.pagination.next_cursor.clone().unwrap();
        paged.page = PageRequest::try_from(
            PageQuery::new(Some("1".to_owned()), Some(cursor), Some("asc".to_owned())).with_count(true),
        )
        .unwrap();
        let second = index.search(&a, Some(&admin()), paged.clone()).await.unwrap();
        assert_eq!(names(&second), ["Cà phê sữa đá"]);
        assert!(second.pagination.next_cursor.is_none());
        paged.filters.insert("status".to_owned(), "archived".to_owned());
        assert!(index.search(&a, Some(&admin()), paged).await.unwrap().data.is_empty());

        // Sửa thẳng dòng trong bảng (đường UPDATE, vd công cụ ngoài): trigger giữ chỉ mục khớp.
        {
            use sea_orm::ConnectionTrait as _;
            let connection = a.database().write();
            let backend = connection.get_database_backend();
            let sql = match backend {
                sea_orm::DbBackend::Sqlite => {
                    "UPDATE kernel_search_docs SET fold_key = 'goi cuon', exact_key = 'gỏi cuốn', primary_fold = 'goi cuon', primary_exact = 'gỏi cuốn' WHERE id = ?"
                }
                _ => "UPDATE kernel_search_docs SET fold_key = 'goi cuon', exact_key = 'gỏi cuốn', primary_fold = 'goi cuon', primary_exact = 'gỏi cuốn' WHERE id = $1",
            };
            connection
                .execute_raw(autoxide_kernel::database::statement(backend, sql, [ids[2].into()]))
                .await
                .unwrap();
        }
        assert_eq!(search(&a, "cuon").await, ["Mã a_b-1"]);
        assert!(search(&a, "a_b").await.is_empty());

        // Sửa rồi đồng bộ lại: chữ cũ biến khỏi chỉ mục, chữ mới tìm được.
        products.put(&a, product(ids[4], root_of(a.id()), "Trà chanh", "Mát lạnh"));
        index.sync(&a, KIND, &[ids[4]]).await.unwrap();
        assert!(search(&a, "đào").await.is_empty());
        assert_eq!(search(&a, "chanh").await, ["Trà chanh"]);
        // Xoá: không còn trong kết quả; dựng lại chỉ mục cho cùng kết quả.
        products.delete(&a, ids[5]);
        index.sync(&a, KIND, &[ids[5]]).await.unwrap();
        assert!(search(&a, "bánh").await.is_empty());
        index.rebuild(&a, Some(KIND)).await.unwrap();
        assert_eq!(search(&a, "phê").await, ["Cà phê sữa đá", "Ca phe muoi"]);
        assert_eq!(search(&b, "phê").await, ["Cà phê của b"]);
    })
    .await
    .unwrap();
}

/// Khách lớn (≥ 1 000 dòng): chữ phổ biến đi đường thường, chữ hiếm đi qua chỉ mục; kết quả, trang, `total`, bộ lọc
/// đúng trên cả hai đường.
#[tokio::test]
async fn chu_pho_bien_va_chu_hiem_cung_dung() {
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let root = root_of(DEFAULT_TENANT);
        let mut ids = Vec::new();
        for row in 0..1100 {
            let id = Uuid::now_v7();
            // Dòng hiếm thứ hai ngoài mẫu chọn đường (1 000 dòng đầu): mẫu đếm được 1, dưới ngưỡng của cả hai database.
            let name = match row {
                700 => "Chung cư hiếm".to_owned(),
                1050 => "Chung cư hiếm nữa".to_owned(),
                _ => format!("Chung {row}"),
            };
            products.put(&tenant, product(id, root, &name, "Hàng chung"));
            ids.push(id);
        }
        for chunk in ids.chunks(200) {
            index.sync(&tenant, KIND, chunk).await.unwrap();
        }
        let mut first = request("chung");
        first.page = PageRequest::try_from(
            PageQuery::new(Some("5".to_owned()), None, Some("asc".to_owned())).with_count(true),
        )
        .unwrap();
        let page = index.search(&tenant, Some(&admin()), first).await.unwrap();
        assert_eq!(page.pagination.total, Some(1100));
        assert_eq!(names(&page), ["Chung 0", "Chung 1", "Chung 2", "Chung 3", "Chung 4"]);
        let hits = index.search(&tenant, Some(&admin()), request("cu hiem")).await.unwrap();
        assert_eq!(names(&hits), ["Chung cư hiếm", "Chung cư hiếm nữa"]);
        // Chữ hiếm trong khách lớn (≥ 1 000 dòng) đi qua chỉ mục: trang theo con trỏ, `total`, bộ lọc vẫn đúng.
        let mut rare = request("cư hiếm");
        rare.filters.insert("status".to_owned(), "active".to_owned());
        rare.page = PageRequest::try_from(
            PageQuery::new(Some("1".to_owned()), None, Some("asc".to_owned())).with_count(true),
        )
        .unwrap();
        let first = index.search(&tenant, Some(&admin()), rare.clone()).await.unwrap();
        assert_eq!(first.pagination.total, Some(2));
        assert_eq!(names(&first), ["Chung cư hiếm"]);
        let cursor = first.pagination.next_cursor.clone().unwrap();
        rare.page = PageRequest::try_from(
            PageQuery::new(Some("1".to_owned()), Some(cursor), Some("asc".to_owned()))
                .with_count(true),
        )
        .unwrap();
        let second = index.search(&tenant, Some(&admin()), rare.clone()).await.unwrap();
        assert_eq!(names(&second), ["Chung cư hiếm nữa"]);
        assert!(second.pagination.next_cursor.is_none());
        rare.filters.insert("status".to_owned(), "archived".to_owned());
        assert!(index.search(&tenant, Some(&admin()), rare).await.unwrap().data.is_empty());
    })
    .await
    .unwrap();
}

/// Chỉ mục "chứa" thật sự có trong database (không âm thầm bỏ qua): bảng FTS5 trên SQLite, index GIN trên
/// Postgres; và chạy đúng trên nhánh database đang test.
#[tokio::test]
async fn chi_muc_chua_co_trong_database() {
    use sea_orm::ConnectionTrait as _;
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, _) = app(test, &products).await;
        let connection = app.default_tenant().database().read().clone();
        let backend = connection.get_database_backend();
        let sql = match backend {
            sea_orm::DbBackend::Sqlite => {
                "SELECT name FROM sqlite_master WHERE name LIKE 'kernel_search_docs_%_text' ORDER BY name"
            }
            _ => {
                "SELECT indexname AS name FROM pg_indexes WHERE schemaname = current_schema() \
                 AND indexname LIKE 'kernel_search_docs_%_text' ORDER BY indexname"
            }
        };
        let rows = connection
            .query_all_raw(autoxide_kernel::database::statement(backend, sql, Vec::<sea_orm::Value>::new()))
            .await
            .unwrap();
        let found: Vec<String> = rows.iter().map(|row| row.try_get("", "name").unwrap()).collect();
        // Postgres không có `pg_trgm` (thiếu contrib): migration bỏ qua index, tìm kiếm vẫn đúng (test khác).
        let expected: &[&str] = if backend == sea_orm::DbBackend::Postgres
            && !connection
                .query_one_raw(autoxide_kernel::database::statement(
                    backend,
                    "SELECT EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'pg_trgm') AS flag",
                    Vec::<sea_orm::Value>::new(),
                ))
                .await
                .unwrap()
                .unwrap()
                .try_get::<bool>("", "flag")
                .unwrap()
        {
            &[]
        } else {
            &["kernel_search_docs_fold_key_text"]
        };
        assert_eq!(found, expected);
    })
    .await
    .unwrap();
}

/// Đo tìm kiếm trên 100 000 tài liệu (chạy tay: `cargo test -p autoxide-kernel --test integration
/// do_tim_kiem_100k -- --ignored --nocapture`, thêm `TEST_DATABASE_URL` để đo Postgres).
#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_tim_kiem_100k() {
    const WORDS: [&str; 24] = [
        "cà",
        "phê",
        "sữa",
        "đá",
        "bánh",
        "mì",
        "phở",
        "bò",
        "gà",
        "trà",
        "đường",
        "muối",
        "dầu",
        "ăn",
        "nước",
        "mắm",
        "gạo",
        "thơm",
        "rau",
        "cải",
        "chua",
        "ngọt",
        "cay",
        "nóng",
    ];
    TestDatabase::run(async |test| {
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let root = root_of(DEFAULT_TENANT);
        let mut seed = 42u64;
        let mut word = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            WORDS[usize::try_from(seed >> 59).unwrap() % WORDS.len()]
        };
        let started = std::time::Instant::now();
        for batch in 0..100 {
            let mut ids = Vec::new();
            for row in 0..1000 {
                let id = Uuid::now_v7();
                let name: Vec<&str> = (0..3).map(|_| word()).collect();
                let mut body: Vec<&str> = (0..40).map(|_| word()).collect();
                if (batch * 1000 + row) % 10_000 == 0 {
                    body.push("xylanh");
                }
                products.put(&tenant, product(id, root, &name.join(" "), &body.join(" ")));
                ids.push(id);
            }
            index.sync(&tenant, KIND, &ids).await.unwrap();
        }
        println!("nạp 100k: {:?}", started.elapsed());
        // Như database thật: SQLite lập thống kê lúc mở kết nối ghi (`PRAGMA optimize`), Postgres nhờ
        // autovacuum. Không có thống kê, SQLite chọn đi theo khoá chính thay vì theo chỉ mục văn bản.
        {
            use sea_orm::ConnectionTrait as _;
            let connection = tenant.database().write();
            // Postgres: `VACUUM` gộp luôn danh sách chờ của GIN (không thì autovacuum làm giữa lúc đo).
            let sql = match connection.get_database_backend() {
                sea_orm::DbBackend::Postgres => "VACUUM ANALYZE kernel_search_docs",
                _ => "ANALYZE",
            };
            connection.execute_unprepared(sql).await.unwrap();
        }
        for text in ["xylanh", "phở bò", "pho bo", "zzzqqq", "ca", "dầu ăn nước"] {
            let mut times = Vec::new();
            let mut found = 0;
            // Khởi động: Postgres chỉ chuyển sang kế hoạch chung của câu đã chuẩn bị sau 5 lần chạy, như máy chủ chạy lâu.
            for _ in 0..6 {
                index.search(&tenant, Some(&admin()), request(text)).await.unwrap();
            }
            for _ in 0..5 {
                let started = std::time::Instant::now();
                let hits = index.search(&tenant, Some(&admin()), request(text)).await.unwrap();
                times.push(started.elapsed());
                found = hits.data.len();
            }
            times.sort();
            println!("{text:>14}: {found:>2} kết quả, trung vị {:?}", times[2]);
        }
    })
    .await
    .unwrap();
}

/// Như `do_tim_kiem_100k` nhưng gần dữ liệu thật: ~3 000 âm tiết tiếng Việt (phụ âm đầu × vần có dấu), tần suất
/// theo Zipf (vài âm tiết rất phổ biến, đa số hiếm). Chạy tay như bài trên.
#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_tim_kiem_100k_thuc_te() {
    const ONSETS: [&str; 22] = [
        "", "b", "c", "ch", "d", "đ", "g", "gi", "h", "kh", "l", "m", "n", "ng", "nh", "ph", "qu",
        "s", "t", "th", "tr", "v",
    ];
    const VOWELS: [[&str; 6]; 9] = [
        ["a", "à", "á", "ả", "ã", "ạ"],
        ["ă", "ằ", "ắ", "ẳ", "ẵ", "ặ"],
        ["ơ", "ờ", "ớ", "ở", "ỡ", "ợ"],
        ["ô", "ồ", "ố", "ổ", "ỗ", "ộ"],
        ["ư", "ừ", "ứ", "ử", "ữ", "ự"],
        ["i", "ì", "í", "ỉ", "ĩ", "ị"],
        ["ê", "ề", "ế", "ể", "ễ", "ệ"],
        ["u", "ù", "ú", "ủ", "ũ", "ụ"],
        ["o", "ò", "ó", "ỏ", "õ", "ọ"],
    ];
    const CODAS: [&str; 6] = ["", "n", "ng", "c", "t", "m"];
    TestDatabase::run(async |test| {
        let mut seed = 7u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 33
        };
        // Từ vựng: mọi tổ hợp, xáo theo bộ sinh số cố định, lấy 3 000.
        let mut vocabulary = Vec::new();
        for onset in ONSETS {
            for vowel in VOWELS {
                for toned in vowel {
                    for coda in CODAS {
                        vocabulary.push(format!("{onset}{toned}{coda}"));
                    }
                }
            }
        }
        for index in (1..vocabulary.len()).rev() {
            let other = usize::try_from(next()).unwrap() % (index + 1);
            vocabulary.swap(index, other);
        }
        vocabulary.truncate(3000);
        // Zipf: bảng cộng dồn 1/r.
        let mut cumulative = Vec::with_capacity(vocabulary.len());
        let mut total = 0.0f64;
        for rank in 1..=vocabulary.len() {
            total += 1.0 / rank as f64;
            cumulative.push(total);
        }
        let mut word = || {
            let target = (next() as f64 / (1u64 << 31) as f64) * total;
            let rank =
                cumulative.partition_point(|value| *value < target).min(vocabulary.len() - 1);
            vocabulary[rank].clone()
        };
        let products = Arc::new(Products::default());
        let (app, index) = app(test, &products).await;
        let tenant = app.default_tenant();
        let root = root_of(DEFAULT_TENANT);
        let started = std::time::Instant::now();
        for _ in 0..100 {
            let mut ids = Vec::new();
            for _ in 0..1000 {
                let id = Uuid::now_v7();
                let name: Vec<String> = (0..4).map(|_| word()).collect();
                let body: Vec<String> = (0..60).map(|_| word()).collect();
                products.put(&tenant, product(id, root, &name.join(" "), &body.join(" ")));
                ids.push(id);
            }
            index.sync(&tenant, KIND, &ids).await.unwrap();
        }
        println!("nạp 100k (thực tế): {:?}", started.elapsed());
        {
            use sea_orm::ConnectionTrait as _;
            let connection = tenant.database().write();
            let sql = match connection.get_database_backend() {
                sea_orm::DbBackend::Postgres => "VACUUM ANALYZE kernel_search_docs",
                _ => "ANALYZE",
            };
            connection.execute_unprepared(sql).await.unwrap();
        }
        let queries = [
            format!("{} {}", vocabulary[0], vocabulary[1]),
            format!("{} {} {}", vocabulary[0], vocabulary[1], vocabulary[2]),
            format!("{} {}", vocabulary[5], vocabulary[9]),
            vocabulary[3].clone(),
            vocabulary[150].clone(),
            vocabulary[2900].clone(),
            autoxide_kernel::search::fold(&format!("{} {}", vocabulary[0], vocabulary[1])),
            "zzzqqq".to_owned(),
        ];
        for text in queries {
            let mut times = Vec::new();
            let mut found = 0;
            // Khởi động: Postgres chỉ chuyển sang kế hoạch chung của câu đã chuẩn bị sau 5 lần chạy, như máy chủ chạy lâu.
            for _ in 0..6 {
                index.search(&tenant, Some(&admin()), request(&text)).await.unwrap();
            }
            for _ in 0..5 {
                let started = std::time::Instant::now();
                let hits = index.search(&tenant, Some(&admin()), request(&text)).await.unwrap();
                times.push(started.elapsed());
                found = hits.data.len();
            }
            times.sort();
            println!("{text:>20}: {found:>2} kết quả, trung vị {:?}", times[2]);
        }
    })
    .await
    .unwrap();
}
