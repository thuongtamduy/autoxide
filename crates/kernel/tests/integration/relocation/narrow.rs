//! Module thu hẹp dòng của mình khi gộp (`RelocationCheck::narrow`), trên module mẫu `docs` của `undeclared`: dòng bỏ
//! lại kéo theo mọi dòng đi theo nó, cột ghi giá trị khác, danh sách ID dài tuỳ ý; bước chép chạy lại sau khi đã commit
//! thì không hỏi lại và báo cùng số dòng.

use super::undeclared::{CreateDocs, add, declared, merge_until, names, page, rewind, seed_docs};
use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::tenancy::{
    Narrowed, NarrowedValue, RelocationCheck, RelocationContext,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Trả lời đặt sẵn, đếm số lần được hỏi.
#[derive(Default)]
struct Answer {
    narrowed: Mutex<Narrowed>,
    asked: AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for Answer {
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        assert_eq!(context.merged_root().as_uuid(), context.source_tenant().as_uuid());
        Ok(self.narrowed.lock().unwrap().clone())
    }
}

struct Narrowing(Arc<Answer>, &'static [&'static str]);

impl Module for Narrowing {
    fn manifest(&self) -> Manifest {
        Manifest::new("docs", "")
            .migrations(|| vec![Box::new(CreateDocs)])
            .relocation(declared(Arc::default()))
            .retained_tables(self.1.iter().copied())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn RelocationCheck>(self.0.clone())
    }
}

async fn narrowing_app(
    test: &TestDatabase,
    retained: &'static [&'static str],
) -> (TestApp, Arc<Answer>, Seeded) {
    let answer = Arc::<Answer>::default();
    let builder = TestApp::builder(test).module(Narrowing(answer.clone(), retained));
    let app = app_built(builder, Shop::default()).await;
    let seeded = seed(&app).await;
    seed_docs(&app, &seeded).await;
    app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
    (app, answer, seeded)
}

async fn id_of(database: &Database, table: &str, name: &str, tenant: Uuid) -> Uuid {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "id").unwrap()
}

#[tokio::test]
async fn rows_are_left_out_or_written_narrower_exactly_once() {
    TestDatabase::run(async |test| {
        let (app, answer, seeded) = narrowing_app(test, &[]).await;
        let north = tenant(&app, "a-north").await;
        let a = tenant(&app, "a").await;
        let (from, n) = (north.database().clone(), north.id().as_uuid());
        let (main, a_id) = (a.database().clone(), a.id());
        let shop = id_of(&from, "docs_page", "shop", n).await;
        let whole = add(&from, "docs_page", n, None, "whole").await;
        let tag = id_of(&from, "docs_tag", "shared", n).await;
        add(&from, "docs_home_block", n, None, "loose").await;
        page(&from, n, seeded.north, "late", tag).await;
        let late = id_of(&from, "docs_page", "late", n).await;
        // Nhiều hơn số tham số một câu lệnh nhận được (SQLite 32 766, Postgres 65 535).
        let many = (0..70_000).map(|_| Uuid::now_v7());
        *answer.narrowed.lock().unwrap() = Narrowed::new()
            .leave_out("docs_page", "id", many.chain([shop, late]))
            // Cột cho phép NULL: khối không thuộc trang chủ nào vẫn sang.
            .leave_out("docs_home_block", "parent_id", [Uuid::now_v7()])
            .write("docs_page", "org_id", NarrowedValue::Uuid(n), [whole])
            .warn("docs_page", "docs.pages_left_out", "2 pages stay behind.");
        let root = OrgId::from_uuid(a_id.as_uuid());
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let warned = plan.warnings.iter().find(|warning| warning.code == "docs.pages_left_out");
        assert_eq!(warned.unwrap().message, "2 pages stay behind.");
        let rows = |table: &str| plan.tables.iter().find(|row| row.table == table).unwrap().rows;
        assert_eq!((rows("docs_page"), rows("docs_revision"), rows("docs_comment")), (2, 2, 2));

        let run = merge_until(&app, "copied").await;
        let asked = answer.asked.load(Ordering::SeqCst);
        let copied = service.get(run).await.unwrap().tables;
        let pages = copied.iter().find(|table| table.table == "docs_page").unwrap();
        assert_eq!(pages.rows, 2);
        assert_eq!(names(&main, "docs_page", a_id).await, ["north", "south", "whole"]);
        assert_eq!(names(&main, "docs_comment", a_id).await.len(), 4, "north and south");
        assert_eq!(count(&main, "docs_page_tag", a_id).await, 2);
        assert_eq!(names(&main, "docs_home_block", a_id).await, ["a-block", "loose"]);
        let unit = Query::select()
            .column(Alias::new("org_id"))
            .from(Alias::new("docs_page"))
            .and_where(Expr::col(Alias::new("id")).eq(whole))
            .to_owned();
        let unit = main.write().query_one(&unit).await.unwrap().unwrap();
        assert_eq!(unit.try_get::<Option<Uuid>>("", "org_id").unwrap(), Some(n));

        // Tiến trình chết sau khi chép commit: chạy lại không hỏi lại module, không chép thêm, báo cùng số dòng.
        rewind(&app, run, "frozen").await;
        assert_eq!(service.step(run, "other").await.unwrap().tables, copied);
        assert_eq!(answer.asked.load(Ordering::SeqCst), asked);
        assert_eq!(service.run(run, "other").await.unwrap().state, "done");
        assert_eq!(names(&main, "docs_page", a_id).await, ["north", "south", "whole"]);
        assert_eq!(
            count(&from, "docs_page", north.id()).await,
            0,
            "deleted with the merged tenant"
        );
        assert_eq!(count(&main, "kernel_relocation_merges", a_id).await, 0);
    })
    .await
    .unwrap();
}

/// Câu trả lời sai (bảng, cột không có; bảng module khác tự chép; cột không phải UUID) là lỗi, không bao giờ bị bỏ qua
/// để rồi chép rộng hơn module muốn.
#[tokio::test]
async fn an_answer_that_cannot_be_applied_is_an_error() {
    TestDatabase::run(async |test| {
        let (app, answer, _) = narrowing_app(test, &["docs_revision"]).await;
        let root = OrgId::from_uuid(tenant(&app, "a").await.id().as_uuid());
        let service = app.api::<TenantRelocations>().unwrap();
        let id = [Uuid::now_v7()];
        for wrong in [
            Narrowed::new().leave_out("docs_pages", "id", id),
            Narrowed::new().leave_out("docs_page", "owner", id),
            Narrowed::new().leave_out("docs_page", "name", id),
            Narrowed::new().leave_out("kernel_org_units", "id", id),
            // Dòng luật bắt giữ đi theo dòng bị bỏ lại: bước dọn sẽ xoá nó.
            Narrowed::new().leave_out("docs_page", "id", id),
            Narrowed::new().write("docs_page", "orgid", NarrowedValue::Bool(false), id),
            Narrowed::new().write("docs_page_tag", "tag_id", NarrowedValue::Uuid(id[0]), id),
        ] {
            *answer.narrowed.lock().unwrap() = wrong.clone();
            let refused = service.plan(&merge(root), Language::En).await;
            assert_eq!(refused.unwrap_err().code(), "internal_error", "{wrong:?}");
        }
        // Module trả lời sai sau khi hai khách đã đóng băng: lượt dừng, không gì được chép, hai khách phục vụ lại.
        *answer.narrowed.lock().unwrap() = Narrowed::new();
        let run = merge_until(&app, "frozen").await;
        *answer.narrowed.lock().unwrap() = Narrowed::new().leave_out("docs_page", "owner", id);
        assert_eq!(service.step(run, "test").await.unwrap().state, "failed");
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }
        assert_eq!(
            names(tenant(&app, "a").await.database(), "docs_page", tenant(&app, "a").await.id())
                .await,
            ["south"]
        );
        // Bảng không sang thì không có gì để thu hẹp.
        *answer.narrowed.lock().unwrap() = Narrowed::new().leave_out("docs_draft", "id", id);
        assert!(service.plan(&merge(root), Language::En).await.unwrap().ready);
    })
    .await
    .unwrap();
}
