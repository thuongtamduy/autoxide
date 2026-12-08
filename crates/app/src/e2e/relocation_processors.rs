//! Sổ bên xử lý khi tách / gộp khách (G22 mục 5, bước 38), cả SQLite và Postgres: tách nhánh `north` của `a` thành
//! `a-north` ở database khác, cả hai khách chụp sổ và khai báo cùng một bên → gộp ngược lại chạy được (trước đây kẹt ở
//! khoá duy nhất), bản chụp gộp theo khoá (lần thấy đầu sớm hơn, `baseline` bên nào cũng tính), khai báo của khách bị
//! gộp không mất (ghi vào ghi chú của khách nhận), khách bị gộp không còn dòng nào.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::json;
use uuid::Uuid;

/// Module giả: mọi khách gửi dữ liệu cho cùng một nhà cung cấp AI ở Mỹ.
struct Vendor;

struct VendorProcessors;

#[autoxide_kernel::async_trait]
impl DataProcessors for VendorProcessors {
    async fn processors(&self, _tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        Ok(vec![
            Processor::new("vendor.ai", "api.example.com", ProcessorService::Ai)
                .country(Some("US")),
        ])
    }
}

impl Module for Vendor {
    fn manifest(&self) -> Manifest {
        Manifest::new("vendor", "Test module that sends personal data abroad.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn DataProcessors>(Arc::new(VendorProcessors))
    }
}

#[derive(serde::Serialize)]
struct Snapshot;

impl Job for Snapshot {
    const KIND: &'static str = "compliance.processors_snapshot";
}

async fn snapshot(app: &TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    JobQueue::new("compliance")
        .enqueue_database(&write, &Snapshot, EnqueueOptions::default())
        .await
        .unwrap();
    write.commit().await.unwrap();
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
}

/// Giao mọi event, chạy mọi job đến hạn, tới khi không còn gì (tách / gộp chờ hàng đợi của khách rỗng).
async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(4).unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        let ran = worker.run_once().await.unwrap();
        if delivered == 0 && ran == 0 {
            return;
        }
    }
}

async fn tenant(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

/// Khai báo của khách `tenant` cho `vendor.ai`, ghi thẳng vào database (như khách đã khai qua REST).
async fn declare(database: &Database, tenant: Uuid, country: &str, note: &str) {
    let insert = Query::insert()
        .into_table(Alias::new("compliance_processor_declarations"))
        .columns(
            [
                "tenant_id",
                "key",
                "processor_name",
                "module_country",
                "country",
                "note",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            tenant.into(),
            "vendor.ai".into(),
            "api.example.com".into(),
            "US".into(),
            country.into(),
            note.into(),
            Timestamp::now().into(),
        ])
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

async fn rows(database: &Database, table: &str, tenant: Uuid) -> Vec<sea_orm::QueryResult> {
    let select = Query::select()
        .expr(Expr::cust("*"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .to_owned();
    database.read().query_all(&select).await.unwrap()
}

#[tokio::test]
async fn gop_khach_co_so_ben_xu_ly_o_ca_hai_ben() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .placement("spare")
            .principal_in("a", "owner", Principal::with_all_permissions(Uuid::from_u128(2)));
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.module(Vendor).build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();

        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        let root = a.id().as_uuid();
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"code": "store", "name": "Store"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let answer = app
            .post("/api/v1/organizations/units")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"parent_id": root, "unit_type": "store", "name": "North"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let north: Uuid = answer.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        snapshot(&app).await;
        let first_seen_a: Timestamp = rows(&main, "compliance_processors", root).await[0]
            .try_get("", "first_seen_at")
            .unwrap();

        settle(&app).await;
        // Tách `north` thành `a-north` ở `spare`; khách mới tự chụp sổ.
        let split =
            RelocationInput::new(RelocationKind::Split, "a".to_owned(), "North leaves.".to_owned())
                .org_id(Some(north))
                .slug(Some("a-north".to_owned()))
                .name(Some("A North".to_owned()))
                .placement(Some("spare".to_owned()))
                .keep_parent(false);
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let moved = tenant(&app, "a-north").await;
        let spare = moved.database().clone();
        snapshot(&app).await;
        assert_eq!(rows(&spare, "compliance_processors", north).await.len(), 1);
        declare(&spare, north, "VN", "theirs").await;
        declare(&main, root, "SG", "ours").await;
        settle(&app).await;

        // Gộp ngược lại: kế hoạch sẵn sàng (không kẹt ở khoá duy nhất), có cảnh báo về khai báo.
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "North is back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root));
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        assert!(plan.to_string().contains("processor declaration"), "{plan}");
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");

        let kept = rows(&main, "compliance_processors", root).await;
        assert_eq!(kept.len(), 1);
        let first_seen: Timestamp = kept[0].try_get("", "first_seen_at").unwrap();
        assert_eq!(first_seen, first_seen_a, "the earlier first sighting wins");
        let declared = rows(&main, "compliance_processor_declarations", root).await;
        assert_eq!(declared.len(), 1);
        let (country, note): (String, String) =
            (declared[0].try_get("", "country").unwrap(), declared[0].try_get("", "note").unwrap());
        assert_eq!(country, "SG");
        assert!(
            note.starts_with("ours") && note.contains("country VN") && note.contains("theirs"),
            "{note}"
        );
        for table in [
            "compliance_processors",
            "compliance_processor_sources",
            "compliance_processor_declarations",
        ] {
            assert!(
                rows(&spare, table, north).await.is_empty(),
                "{table} left at the merged tenant"
            );
        }
    })
    .await
    .unwrap();
}
