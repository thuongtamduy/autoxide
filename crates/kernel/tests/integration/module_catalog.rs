//! Sổ module đã cài: `GET /api/v1/kernel/modules`, `GET /api/v1/kernel/modules/{name}`
//! và hai tool MCP `kernel.list_modules`, `kernel.get_module`. Gate chạy file này trên cả hai
//! database.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::http::Deprecation;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig, HttpConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");

/// Migration tạo bảng `notes_items`.
struct CreateItems;

impl autoxide_kernel::migration::Migration for CreateItems {
    fn name(&self) -> &'static str {
        "m0001_create_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("notes_items").column(schema::uuid("id").primary_key()));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("notes_items");
    }
}

/// Migration thứ hai, test để nó chưa áp dụng.
struct AddIndex;

impl autoxide_kernel::migration::Migration for AddIndex {
    fn name(&self) -> &'static str {
        "m0002_add_index"
    }

    fn up(&self, _plan: &mut Plan) {}

    fn down(&self, _plan: &mut Plan) {}
}

struct Noop;

#[async_trait::async_trait]
impl JobHandler for Noop {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        Ok(())
    }
}

/// Module khai đủ mọi thứ mà sổ liệt kê.
struct Notes {
    /// Có migration thứ hai không (để giả lập migration chưa áp dụng).
    second_migration: bool,
}

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        let second_migration = self.second_migration;
        Manifest::new("notes", "")
            .migrations(move || {
                let mut migrations: Vec<Box<dyn Migration>> = vec![Box::new(CreateItems)];
                if second_migration {
                    migrations.push(Box::new(AddIndex));
                }
                migrations
            })
            .permissions([NOTES_WRITE])
            .events([EventInfo::new("notes.note_created", "A note was created.")])
            .schedules([Schedule::new(
                "notes.nightly",
                "notes.cleanup",
                Duration::from_secs(86_400),
            )])
            .deprecations([Deprecation::get("/{id}", "2026-11-01").successor("/api/v2/notes/{id}")])
            .features([autoxide_kernel::unstable::entitlement::Feature::new(
                "notes.sharing",
                "Share notes by link.",
            )])
            .limits([
                autoxide_kernel::unstable::entitlement::Limit::count("notes.notes", "Notes kept."),
                autoxide_kernel::unstable::entitlement::Limit::amount(
                    "notes.bytes",
                    "Text stored.",
                    "bytes",
                ),
            ])
            .translation("vi", "{}")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.job(JobRegistration::new("notes.cleanup", Arc::new(Noop)))?;
        context.tools([Tool::new(
            "count",
            "Count notes.",
            |_: TenantContext, _: Principal, _: NoInput| async { Ok(json!({ "count": 0 })) },
        )
        .requires(NOTES_WRITE)
        .read_only()])?;
        Ok(())
    }
}

/// `admin` có mọi permission; `writer` chỉ có `notes.write`.
struct FakeAuthenticator;

#[async_trait::async_trait]
impl Authenticator for FakeAuthenticator {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &autoxide_kernel::unstable::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        match authorization {
            Some("Bearer admin") => Ok(Principal::new(
                Uuid::nil(),
                ["kernel.modules.read".to_owned(), "notes.write".to_owned()],
            )),
            Some("Bearer writer") => Ok(Principal::new(Uuid::nil(), ["notes.write".to_owned()])),
            _ => Err(Error::unauthenticated("auth.missing_token", "Sign in.")),
        }
    }
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

/// Dựng chương trình như binary: đăng ký, áp dụng migration của bản đầu, khởi động, ghép router.
async fn start(db: &Database, second_migration: bool) -> (Modules, Router) {
    // Áp migration của bản chỉ có migration đầu; bản chạy thật có thể có thêm migration
    // thứ hai, chưa áp dụng.
    let first = Modules::new(vec![Box::new(Notes { second_migration: false })]).unwrap();
    first.migrator().unwrap().up(db).await.unwrap();

    let mut modules = Modules::new(vec![Box::new(Notes { second_migration })]).unwrap();
    modules.start(db).unwrap();
    let source = ConfigSource::default();
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let config = reader.finish(config).unwrap().0;
    let extras = autoxide_kernel::unstable::http::Extras::default()
        .authenticator(Some(Arc::new(FakeAuthenticator)))
        .tools(modules.tools().unwrap())
        .translations(modules.translations().clone());
    let router = autoxide_kernel::unstable::http::build(
        &config,
        autoxide_kernel::host::http::health_routes(
            db.clone(),
            autoxide_kernel::host::http::Draining::default(),
        ),
        modules.routes(),
        extras,
    )
    .router;
    (modules, router.into_axum())
}

async fn get(app: Router, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::get(path);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn liet_ke_moi_module_theo_thu_tu_dang_ky_kem_khai_bao() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let (_modules, app) = start(&db, false).await;

        let (status, body) = get(app, "/api/v1/kernel/modules", Some("admin")).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        let modules = body["data"].as_array().unwrap();
        let names: Vec<&str> = modules.iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["kernel", "antispam", "notes"]);
        assert_eq!(modules[0]["internal"], true);
        assert_eq!(modules[0]["always_enabled"], true, "module nội bộ luôn bật");
        assert_eq!(modules[0]["permissions"][0]["name"], "kernel.modules.read");
        let tools: Vec<&str> =
            modules[0]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            tools,
            [
                "kernel.list_modules",
                "kernel.get_module",
                "kernel.list_ops_alerts",
                "kernel.ops_backlog",
                "kernel.navigation",
                "kernel.get_record_activity",
                "kernel.list_record_types",
                "kernel.list_work",
                "kernel.count_work",
                "kernel.find_records",
                "kernel.list_figures",
                "kernel.set_setting",
                "kernel.delete_setting",
                "kernel.list_settings",
                "kernel.list_settings_of_tenant",
                "kernel.set_setting_of_tenant",
                "kernel.delete_setting_of_tenant",
                "kernel.test_connection",
                "kernel.list_connection_webhooks",
                "kernel.current_tenant",
                "kernel.list_tenants",
                "kernel.get_tenant",
                "kernel.create_tenant",
                "kernel.update_tenant",
                "kernel.list_placements",
                "kernel.erase_tenant",
                "kernel.list_domains",
                "kernel.add_domain",
                "kernel.verify_domain",
                "kernel.update_domain",
                "kernel.remove_tenant_domain",
                "kernel.move_tenant",
                "kernel.get_tenant_move",
                "kernel.migrate_placements",
                "kernel.get_migration_run",
                "kernel.list_placement_migrations",
                "kernel.request_log",
                "kernel.relocate_tenant",
                "kernel.get_relocation",
                "kernel.cancel_relocation",
                "kernel.request_relocation",
                "kernel.get_relocation_request",
                "kernel.list_sandboxes",
                "kernel.create_sandbox",
                "kernel.extend_sandbox",
                "kernel.delete_sandbox",
                "kernel.list_sandbox_messages",
                "kernel.list_feature_flags",
                "kernel.set_feature_flag_rollout",
                "kernel.set_tenant_feature_flag",
                "kernel.remove_tenant_feature_flag",
                "kernel.list_my_feature_flags",
                "kernel.list_importers",
                "kernel.download_import_template",
                "kernel.create_import",
                "kernel.list_imports",
                "kernel.get_import",
                "kernel.cancel_import",
                "kernel.list_import_errors",
                "kernel.list_exporters",
                "kernel.create_export",
                "kernel.list_exports",
                "kernel.get_export",
                "kernel.download_export",
                "kernel.delete_export",
                "kernel.list_jobs",
                "kernel.get_job",
                "kernel.retry_job",
                "kernel.list_dead_jobs",
                "kernel.retry_dead_job",
                "kernel.list_dead_event_deliveries",
                "kernel.retry_dead_event_delivery",
                "kernel.list_approvals",
                "kernel.get_approval",
                "kernel.decide_approval",
                "kernel.list_share_kinds",
                "kernel.list_shares",
                "kernel.share_record",
                "kernel.revoke_share",
                "kernel.list_plans",
                "kernel.get_plan",
                "kernel.create_plan",
                "kernel.update_plan",
                "kernel.delete_plan",
                "kernel.get_tenant_plan",
                "kernel.set_tenant_plan",
                "kernel.remove_tenant_plan",
                "kernel.my_plan"
            ]
        );

        let notes = &modules[2];
        assert_eq!(
            *notes,
            json!({
                "name": "notes",
                "description": "",
                "resources": [],
                "prompts": [],
                "internal": false,
                "content": null,
                "position": 2,
                "permissions": [{ "name": "notes.write", "description": "Write notes.", "risk": "write" }],
                "events": [{ "name": "notes.note_created", "description": "A note was created." }],
                "subscriptions": [],
                "jobs": ["notes.cleanup"],
                "schedules": [{ "name": "notes.nightly", "kind": "notes.cleanup", "every_seconds": 86_400 }],
                "tools": [{
                    "name": "notes.count",
                    "description": "Count notes.",
                    "permissions": ["notes.write"],
                    "also_requires": [],
                    "read_only": true,
                    "deprecation": null,
                    "destructive": false,
                }],
                "deprecations": [{
                    "method": "GET",
                    "path": "/api/v1/notes/{id}",
                    "since": "2026-11-01",
                    "sunset": null,
                    "successor": "/api/v2/notes/{id}",
                }],
                "languages": ["vi"],
                // Danh sách không đọc database.
                "migrations": [{ "name": "m0001_create_items", "applied": null }],
                "features": [{ "key": "notes.sharing", "description": "Share notes by link." }],
                "limits": [
                    { "key": "notes.notes", "description": "Notes kept.", "kind": "count", "unit": null, "period": null, "parts": null },
                    { "key": "notes.bytes", "description": "Text stored.", "kind": "amount", "unit": "bytes", "period": null, "parts": null },
                ],
                "always_enabled": false,
                "requires": [],
                "stability": "official",
            })
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mot_module_kem_trang_thai_migration_doc_tu_database() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let (_modules, app) = start(&db, true).await;

        let (status, body) = get(app.clone(), "/api/v1/kernel/modules/notes", Some("admin")).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["data"]["migrations"],
            json!([
                { "name": "m0001_create_items", "applied": true },
                { "name": "m0002_add_index", "applied": false },
            ])
        );

        let (status, body) = get(app, "/api/v1/kernel/modules/kernel", Some("admin")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Database của test chưa có bảng của `kernel`: đọc trạng thái không tạo bảng, chỉ báo.
        assert_eq!(body["data"]["migrations"][0]["name"], "m0001_create_kernel");
        assert!(body["data"]["migrations"][0]["applied"].is_boolean());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_khong_co_thi_404_kem_ma_on_dinh() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let (_modules, app) = start(&db, false).await;

        let (status, body) = get(app, "/api/v1/kernel/modules/shop", Some("admin")).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "kernel.module_not_found");
        assert!(body["detail"].as_str().unwrap().contains("`shop`"), "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn can_permission_va_dang_nhap() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let (_modules, app) = start(&db, false).await;

        let (status, body) = get(app.clone(), "/api/v1/kernel/modules", Some("writer")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "permission_denied");

        let (status, _) = get(app.clone(), "/api/v1/kernel/modules/notes", Some("writer")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = get(app, "/api/v1/kernel/modules", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_tra_cung_ket_qua_voi_rest() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let (modules, app) = start(&db, true).await;
        let tools = modules.tools().unwrap();
        let tool = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap().clone();
        let admin = Principal::new(Uuid::nil(), ["kernel.modules.read".to_owned()]);
        let tenant = TenantContext::default_on(db.clone());
        let writer = Principal::new(Uuid::nil(), ["notes.write".to_owned()]);

        let list = tool("kernel.list_modules");
        assert!(list.is_read_only());
        assert!(list.allows(&admin) && !list.allows(&writer));
        let listed = list.call(tenant.clone(), admin.clone(), json!({})).await.unwrap();
        let (_, rest) = get(app.clone(), "/api/v1/kernel/modules", Some("admin")).await;
        assert_eq!(listed["data"], rest["data"]);
        assert_eq!(listed["pagination"], rest["pagination"]);
        // Cùng tham số trang thì cùng trang và cùng con trỏ; theo `next_cursor` tới hết, đúng thứ tự khởi động.
        let first = list
            .call(tenant.clone(), admin.clone(), json!({"limit": 2, "count": true}))
            .await
            .unwrap();
        let (_, rest) =
            get(app.clone(), "/api/v1/kernel/modules?limit=2&count=true", Some("admin")).await;
        assert_eq!(first["data"], rest["data"]);
        assert_eq!(first["pagination"], rest["pagination"]);
        assert_eq!(first["pagination"]["total"], 3);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let second = list
            .call(tenant.clone(), admin.clone(), json!({"limit": 2, "cursor": cursor}))
            .await
            .unwrap();
        let names = |page: &Value| -> Vec<String> {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["name"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!([names(&first), names(&second)].concat(), ["kernel", "antispam", "notes"]);
        assert_eq!(second["pagination"]["next_cursor"], Value::Null);
        let (_, reversed) =
            get(app.clone(), "/api/v1/kernel/modules?order=desc&limit=1", Some("admin")).await;
        assert_eq!(names(&reversed), ["notes"]);

        let one = tool("kernel.get_module");
        let described =
            one.call(tenant.clone(), admin.clone(), json!({ "name": "notes" })).await.unwrap();
        let (_, rest) = get(app, "/api/v1/kernel/modules/notes", Some("admin")).await;
        assert_eq!(described, rest["data"]);

        let missing =
            one.call(tenant.clone(), admin.clone(), json!({ "name": "shop" })).await.unwrap_err();
        assert_eq!(missing.code(), "kernel.module_not_found");
        let invalid = one.call(tenant.clone(), admin, json!({ "name": "" })).await.unwrap_err();
        assert_eq!(invalid.code(), "validation_failed");
    })
    .await
    .unwrap();
}
