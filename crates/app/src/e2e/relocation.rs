//! Tách / gộp khách trên chương trình có mọi module: mọi bảng cấp khách của mọi module có chính sách; khách
//! `a` có cây tổ chức (`organizations`), cài đặt riêng ở các nút (`organizations_setting`, dữ liệu theo đơn vị) và
//! audit log (chuỗi niêm phong); tách nhánh `north` thành khách riêng ở database `spare` (khách gốc mới) — cài đặt của
//! nhánh đi theo nhánh, audit về nhánh được ghi lại vào chuỗi của khách mới mà chuỗi nguồn không gãy (kiểm chuỗi xanh
//! ở cả hai database); gộp ngược lại thì mọi bảng của `a` y như trước khi tách. Chạy trên database gate đang chọn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};

/// Bảng theo đơn vị của các bài này: giá trị cài đặt riêng của từng nút.
const SETTINGS: &str = "organizations_setting";
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait as _, DatabaseBackend};
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
        // Máy nhận webhook của bài tách / gộp chạy trên 127.0.0.1, giao thức http.
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_HTTP", "true")
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true")
        .tenant("a")
        .placement("spare")
        .user("platform", 1, &["kernel.tenants.relocate", "kernel.tenants.read"])
        .principal_in("a", "owner", Principal::with_all_permissions(Uuid::from_u128(2)));
    builder = with_modules(builder);
    let app = builder.build().await.unwrap();
    app.skip_relocation_wait().unwrap();
    app
}

/// Mọi module của binary, cùng module mẫu `notes` (không đăng ký sẵn trong binary, nhưng người ta chép theo nó: chính
/// sách tách / gộp của nó phải đúng như mọi module khác).
fn with_modules(mut builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.boxed_module(Box::new(autoxide_notes::module()))
}

async fn tenant(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

/// Giao mọi event, chạy mọi job đến hạn, tới khi không còn gì.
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

async fn unit(app: &TestApp, parent: Uuid, name: &str) -> Uuid {
    let body = json!({"parent_id": parent, "unit_type": "store", "name": name});
    let answer = app
        .post("/api/v1/organizations/units")
        .token("owner")
        .header("autoxide-tenant", "a")
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().parse().unwrap()
}

/// Một ghi chú ở nút `org` của khách `a` (qua REST): một dòng `notes_note` và một dòng `notes_changes`.
async fn note(app: &TestApp, org: Uuid, title: &str) {
    let answer = app
        .post("/api/v1/notes")
        .token("owner")
        .header("autoxide-tenant", "a")
        .json(json!({"title": title, "body": "text", "org_id": org}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
}

/// Hồ sơ của module `privacy` ở khách `a` (qua REST): một mục đích (kèm thông báo), một lần đồng ý (sổ + trạng thái),
/// một yêu cầu của chủ thể, một sự cố.
async fn privacy_records(app: &TestApp) {
    let calls = [
        (
            "POST",
            "/api/v1/privacy/purposes".to_owned(),
            json!({"key": "marketing.email", "name": "Offers", "notice": "Offers by email."}),
        ),
        ("POST", "/api/v1/privacy/me/requests".to_owned(), json!({"kind": "access"})),
        (
            "POST",
            "/api/v1/privacy/breaches".to_owned(),
            json!({"title": "Lost laptop", "description": "A laptop was lost.", "severity": "medium", "contact": "dpo@example.com"}),
        ),
    ];
    let mut purpose = String::new();
    for (method, path, body) in calls {
        let method = autoxide_testkit::http::Method::from_name(method).unwrap();
        let answer = app
            .request(method, &path)
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{path}: {}", answer.text());
        if purpose.is_empty() {
            purpose = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        }
    }
    let answer = app
        .put(&format!("/api/v1/privacy/me/consents/{purpose}"))
        .token("owner")
        .header("autoxide-tenant", "a")
        .json(json!({"granted": true, "notice_version": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
}

/// Các bảng cấp khách của module `privacy`.
const PRIVACY_TABLES: [&str; 6] = [
    "privacy_purpose",
    "privacy_notice",
    "privacy_consent",
    "privacy_consent_state",
    "privacy_request",
    "privacy_breach",
];

/// Một dòng ở mỗi bảng `privacy` của khách `tenant` trên `database`, ghi thẳng (khách vừa tách chưa có người dùng thử).
async fn privacy_rows_at(database: &Database, tenant: Uuid) -> Vec<Uuid> {
    let now = Timestamp::now();
    let ids: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
    let (purpose, user) = (Uuid::now_v7(), Uuid::from_u128(2));
    let rows: [(&str, Vec<&str>, Vec<sea_orm::Value>); 6] = [
        (
            "privacy_purpose",
            vec![
                "tenant_id",
                "id",
                "key",
                "name",
                "description",
                "version",
                "active",
                "controller_id",
                "created_at",
                "updated_at",
            ],
            vec![
                tenant.into(),
                purpose.into(),
                "north.offers".into(),
                "North offers".into(),
                "".into(),
                1.into(),
                true.into(),
                tenant.into(),
                now.into(),
                now.into(),
            ],
        ),
        (
            "privacy_notice",
            vec![
                "tenant_id",
                "id",
                "purpose_id",
                "version",
                "text",
                "data_kinds",
                "sensitive",
                "created_at",
            ],
            vec![
                tenant.into(),
                ids[0].into(),
                purpose.into(),
                1.into(),
                "North sends offers.".into(),
                "email".into(),
                false.into(),
                now.into(),
            ],
        ),
        (
            "privacy_consent",
            vec![
                "tenant_id",
                "id",
                "user_id",
                "purpose_id",
                "notice_version",
                "granted",
                "channel",
                "recorded_at",
            ],
            vec![
                tenant.into(),
                ids[1].into(),
                user.into(),
                purpose.into(),
                1.into(),
                true.into(),
                "web".into(),
                now.into(),
            ],
        ),
        (
            "privacy_consent_state",
            vec![
                "tenant_id",
                "id",
                "user_id",
                "purpose_id",
                "granted",
                "notice_version",
                "channel",
                "updated_at",
            ],
            vec![
                tenant.into(),
                ids[2].into(),
                user.into(),
                purpose.into(),
                true.into(),
                1.into(),
                "web".into(),
                now.into(),
            ],
        ),
        (
            "privacy_request",
            vec![
                "tenant_id",
                "id",
                "user_id",
                "kind",
                "status",
                "details",
                "channel",
                "received_at",
                "respond_by",
                "due_at",
                "third_parties",
                "extension_days",
                "rule_version",
                "updated_at",
            ],
            vec![
                tenant.into(),
                ids[3].into(),
                user.into(),
                "access".into(),
                "received".into(),
                "".into(),
                "self".into(),
                now.into(),
                now.into(),
                now.into(),
                false.into(),
                0.into(),
                "2026-01-01".into(),
                now.into(),
            ],
        ),
        (
            "privacy_breach",
            vec![
                "tenant_id",
                "id",
                "title",
                "description",
                "severity",
                "data_kinds",
                "sensitive",
                "special_data",
                "detected_at",
                "consequences",
                "measures",
                "contact",
                "status",
                "authority_due_at",
                "rule_version",
                "created_at",
                "updated_at",
            ],
            vec![
                tenant.into(),
                ids[4].into(),
                "Lost phone".into(),
                "A phone was lost.".into(),
                "low".into(),
                "".into(),
                false.into(),
                false.into(),
                now.into(),
                "".into(),
                "".into(),
                "dpo@example.com".into(),
                "open".into(),
                now.into(),
                "2026-01-01".into(),
                now.into(),
                now.into(),
            ],
        ),
    ];
    for (table, columns, values) in rows {
        let insert = Query::insert()
            .into_table(Alias::new(table))
            .columns(columns.into_iter().map(Alias::new))
            .values_panic(values.into_iter().map(Into::into))
            .to_owned();
        database.write().execute(&insert).await.unwrap();
    }
    std::iter::once(purpose).chain(ids).collect()
}

/// Múi giờ `zone` riêng cho nút `org` của khách `slug` (qua REST, như người dùng thật): một dòng của [`SETTINGS`].
async fn set_time_zone(app: &TestApp, slug: &str, org: Uuid, zone: &str) {
    let answer = app
        .put(&format!("/api/v1/organizations/units/{org}/settings/organizations.timezone"))
        .token("owner")
        .header("autoxide-tenant", slug)
        .json(json!({"value": zone}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
}

/// Bảng có cột `tenant_id` của `database`.
async fn tenant_tables(database: &Database) -> Vec<String> {
    let backend = database.write().get_database_backend();
    let sql = match backend {
        DatabaseBackend::Sqlite => {
            "SELECT m.name AS name FROM sqlite_master m WHERE m.type = 'table' AND EXISTS \
             (SELECT 1 FROM pragma_table_info(m.name) c WHERE c.name = 'tenant_id') ORDER BY m.name"
        }
        _ => {
            "SELECT table_name::text AS name FROM information_schema.columns WHERE \
             table_schema = current_schema() AND column_name = 'tenant_id' ORDER BY table_name"
        }
    };
    let rows = database
        .write()
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
    rows.iter().map(|row| row.try_get::<String>("", "name").unwrap()).collect()
}

/// Một giá trị dạng chữ (thử từng kiểu; cùng database thì luôn cùng kết quả).
fn text(row: &sea_orm::QueryResult, column: &str) -> String {
    macro_rules! attempt {
        ($($kind:ty),*) => {
            $(if let Ok(value) = row.try_get::<Option<$kind>>("", column) {
                return format!("{value:?}");
            })*
        };
    }
    attempt!(Uuid, Timestamp, Date, i64, i32, i16, bool, f64, String, Vec<u8>);
    "?".to_owned()
}

/// Mọi dòng của khách `tenant` trong mọi bảng cấp khách của `database` (trừ bảng mà tách / gộp
/// thêm dòng theo thiết kế: audit, hàng đợi, nhật ký request, nhật ký dời kho).
async fn dump(database: &Database, tenant: TenantId) -> Vec<String> {
    let skip = |table: &str| {
        table.starts_with("audit_")
            || table.ends_with("_events")
            || table.ends_with("_jobs")
            || table == "kernel_request_log"
            || table == "kernel_throttle"
            || table.starts_with("kernel_tenant")
            || table == "kernel_relocations"
            || table == "kernel_migration_runs"
    };
    let mut rows = Vec::new();
    for table in tenant_tables(database).await.into_iter().filter(|table| !skip(table)) {
        let select = Query::select()
            .expr(Expr::cust("*"))
            .from(Alias::new(table.as_str()))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .to_owned();
        for row in database.write().query_all(&select).await.unwrap() {
            let values: Vec<String> = row
                .column_names()
                .iter()
                .map(|column| format!("{column}={}", text(&row, column)))
                .collect();
            rows.push(format!("{table}: {}", values.join(", ")));
        }
    }
    rows.sort();
    rows
}

async fn count(database: &Database, table: &str, condition: (&str, Uuid)) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new(condition.0)).eq(condition.1))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "n").unwrap()
}

async fn checks_pass(app: &TestApp) {
    for (module, check) in app.modules().checks() {
        if module == "audit" {
            let finding = check.run().await;
            assert_eq!(finding.status, Status::Ok, "{module}.{}: {}", check.name, finding.message);
        }
    }
}

#[tokio::test]
async fn split_and_merge_with_every_module() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantRelocations>().unwrap();
        // Mọi bảng cấp khách của mọi module đã khai chính sách tách / gộp.
        let uncovered = service.uncovered_tables(app.default_tenant().database()).await.unwrap();
        assert!(uncovered.is_empty(), "tables without a relocation policy: {uncovered:?}");

        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        let body = json!({"code": "store", "name": "Store"});
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let root = a.id().as_uuid();
        let north = unit(&app, root, "North").await;
        let shop = unit(&app, north, "North shop").await;
        set_time_zone(&app, "a", north, "Asia/Ho_Chi_Minh").await;
        set_time_zone(&app, "a", shop, "Asia/Bangkok").await;
        set_time_zone(&app, "a", root, "Asia/Tokyo").await;
        // Ghi chú ở hai nút trong nhánh `north` và một ở gốc (module mẫu `notes`, chính sách `by_org`).
        for (org, title) in [(north, "North plan"), (shop, "Shop plan"), (root, "Head office plan")]
        {
            note(&app, org, title).await;
        }
        privacy_records(&app).await;
        settle(&app).await;
        // Uỷ quyền sang khách con mang đơn vị của KHÁCH CON (không có trong cây của `a`): bảng mà đơn vị quyết định
        // quyền (`Relocation::access_scoped`) không bao giờ bị báo hay gắn lại.
        let delegation = Query::insert()
            .into_table(Alias::new("auth_delegation"))
            .columns(
                ["tenant_id", "id", "child_tenant_id", "role_id", "org_id", "reason", "created_at"]
                    .map(Alias::new),
            )
            .values_panic([
                root.into(),
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                "Support the child shop".into(),
                Timestamp::now().into(),
            ])
            .to_owned();
        main.write().execute(&delegation).await.unwrap();
        // Mọi bảng mang đơn vị của mọi module đọc được, không dòng nào bị báo là ngoài cây.
        let stray = service.stray_units(a.id()).await.unwrap();
        assert!(stray.is_empty(), "{stray:?}");
        // Endpoint webhook của cả khách `a`, có header tuỳ biến (giá trị niêm phong bằng khoá của khách).
        let receiver = autoxide_testkit::FakeProviderServer::start().await.unwrap();
        receiver.reply("POST", "/hook", 200, json!({}));
        let body = json!({
            "url": format!("{}/hook", receiver.url()),
            "events": ["webhooks.endpoint_created"],
            "headers": {"X-Api-Key": "receiver-key"},
        });
        let answer = app
            .post("/api/v1/webhooks")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let hook = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        receiver.take_requests();

        let before = dump(&main, a.id()).await;
        let audit_before = count(&main, "audit_entry", ("tenant_id", root)).await;
        assert_eq!(count(&main, SETTINGS, ("tenant_id", root)).await, 3);

        // Tách `north` thành khách gốc riêng ở `spare`.
        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        let plan = serde_json::to_value(service.plan(&split, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        // Mọi bảng của `notes` (module mẫu) có chính sách khai rõ, không phải kernel đoán theo cột.
        let inferred: Vec<&Value> = plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|warning| warning["code"] == "relocation_policy_inferred")
            .collect();
        assert!(inferred.is_empty(), "{inferred:?}");
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        let moved = tenant(&app, "a-north").await;
        let spare = moved.database().clone();
        assert_eq!(moved.id().as_uuid(), north);
        // Cài đặt của hai nút trong nhánh đi theo; cài đặt ở gốc ở lại.
        assert_eq!(count(&spare, SETTINGS, ("tenant_id", north)).await, 2);
        assert_eq!(count(&main, SETTINGS, ("tenant_id", root)).await, 1);
        assert_eq!(count(&spare, "organizations_unit", ("tenant_id", north)).await, 2);
        // Ghi chú và luồng thay đổi của chúng đi theo nút; ghi chú ở gốc ở lại. Mỗi bên có thêm một mốc "đồng bộ lại
        // từ đầu" trong luồng thay đổi (bài `device_cursor_must_reload_after_split_and_merge`).
        assert_eq!(count(&spare, "notes_note", ("tenant_id", north)).await, 2);
        assert_eq!(count(&main, "notes_note", ("tenant_id", root)).await, 1);
        assert_eq!(count(&spare, "notes_changes", ("tenant_id", north)).await, 2 + 1);
        assert_eq!(count(&main, "notes_changes", ("tenant_id", root)).await, 1 + 1);
        // `privacy`: mọi bảng ở lại khách nguồn — khách mới (bên kiểm soát khác) tự khai mục đích, tự xin đồng ý.
        for table in PRIVACY_TABLES {
            assert_eq!(
                count(&spare, table, ("tenant_id", north)).await,
                0,
                "{table} at the new tenant"
            );
            assert_eq!(count(&main, table, ("tenant_id", root)).await, 1, "{table} at the source");
        }
        // Khách mới tự khai một mục đích và có hồ sơ của riêng nó trước khi gộp lại.
        let privacy_ids = privacy_rows_at(&spare, north).await;
        // Nhánh rời đi cùng dữ liệu của nó: nguồn không còn dòng trỏ vào nút đã rời.
        let stray = service.stray_units(a.id()).await.unwrap();
        assert!(stray.is_empty(), "{stray:?}");
        checks_pass(&app).await;
        // Endpoint webhook là cấu hình của khách nguồn: ở lại, không sang khách mới (không có bản niêm phong sai khoá).
        assert_eq!(count(&spare, "webhooks_endpoint", ("tenant_id", north)).await, 0);
        assert_eq!(count(&main, "webhooks_endpoint", ("tenant_id", root)).await, 1);
        // Audit về nhánh được ghi lại ở khách mới; nguồn giữ nguyên mọi dòng cũ. Chuỗi niêm phong của audit kiểm được
        // ở cả hai database (`checks_pass` ở trên).
        assert!(count(&spare, "audit_entry", ("tenant_id", north)).await > 0);
        assert!(count(&main, "audit_entry", ("tenant_id", root)).await >= audit_before);

        // Gộp ngược lại dưới gốc của `a`: mọi bảng của `a` như trước khi tách.
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch comes back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root));
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        let after = dump(&main, a.id()).await;
        let missing: Vec<&String> = before.iter().filter(|row| !after.contains(row)).collect();
        // Chỉ luồng thay đổi có thêm dòng: mốc "đồng bộ lại từ đầu" của lần tách và lần gộp; và hồ sơ `privacy` khách mới
        // ghi trong lúc tách (kiểm riêng dưới đây).
        let extra: Vec<&String> = after
            .iter()
            .filter(|row| {
                !before.contains(row)
                    && !row.starts_with("notes_changes: ")
                    && !privacy_ids.iter().any(|id| row.contains(&id.to_string()))
            })
            .collect();
        // `privacy`: mục đích, thông báo, sổ đồng ý, yêu cầu, sự cố của khách đã gộp chuyển sang khách nhận, không bỏ;
        // trạng thái đồng ý thì không (đồng ý cho khách đã gộp không thành đồng ý cho khách nhận): khách đã gộp không giữ
        // dòng nào (dọn như xoá hẳn khách), nên nó mất theo.
        for table in PRIVACY_TABLES {
            let expected = if table == "privacy_consent_state" { 1 } else { 2 };
            assert_eq!(
                count(&main, table, ("tenant_id", root)).await,
                expected,
                "{table} at the receiving tenant"
            );
        }
        assert_eq!(count(&spare, "privacy_consent_state", ("tenant_id", north)).await, 0);
        // Mục đích nhập về mang thông báo của khách đã gộp: không nhận đồng ý mới cho tới khi khách nhận đăng thông báo
        // của mình.
        let imported = privacy_ids[0];
        let consent = json!({"granted": true, "notice_version": 1});
        let refused = app
            .put(&format!("/api/v1/privacy/me/consents/{imported}"))
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(consent.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(
            refused.json()["code"],
            "privacy.notice_of_other_controller",
            "{}",
            refused.text()
        );
        let published = app
            .post(&format!("/api/v1/privacy/purposes/{imported}/notices"))
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"text": "A sends offers."}))
            .send()
            .await
            .unwrap();
        assert_eq!(published.status_code(), 201, "{}", published.text());
        assert_eq!(published.json()["data"]["inherited"], false);
        let granted = app
            .put(&format!("/api/v1/privacy/me/consents/{imported}"))
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"granted": true, "notice_version": 2}))
            .send()
            .await
            .unwrap();
        assert_eq!(granted.status_code(), 200, "{}", granted.text());
        for table in PRIVACY_TABLES.iter().filter(|table| **table != "privacy_consent_state") {
            assert_eq!(
                count(&spare, table, ("tenant_id", north)).await,
                0,
                "{table} left at the merged tenant"
            );
        }
        assert!(missing.is_empty() && extra.is_empty(), "missing: {missing:#?}\nextra: {extra:#?}");
        checks_pass(&app).await;
        // Header tuỳ biến của endpoint còn mở được sau tách và gộp: lần gửi thử tới máy nhận mang đúng giá trị.
        let answer = app
            .post(&format!("/api/v1/webhooks/{hook}/test"))
            .token("owner")
            .header("autoxide-tenant", "a")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 202, "{}", answer.text());
        settle(&app).await;
        let sent = receiver.take_requests();
        assert!(!sent.is_empty(), "the test event reached the receiver");
        assert!(sent.iter().all(|request| request.header("x-api-key") == Some("receiver-key")));
        let status = app
            .get(&format!("/api/v1/kernel/relocations/{}", started.id))
            .token("platform")
            .send()
            .await
            .unwrap();
        assert_eq!(status.json()["data"]["state"], json!("done"));
    })
    .await
    .unwrap();
}

/// Luồng thay đổi ghi chú của khách `slug` sau con trỏ `cursor` (không con trỏ: từ đầu): trạng thái HTTP, `(id,
/// deleted)` của từng mục, và con trỏ của mục cuối.
async fn changes(
    app: &TestApp,
    slug: &str,
    cursor: Option<&str>,
) -> (u16, Vec<(Uuid, bool)>, Option<String>) {
    let path = match cursor {
        Some(cursor) => format!("/api/v1/notes/changes?cursor={cursor}"),
        None => "/api/v1/notes/changes".to_owned(),
    };
    let answer =
        app.get(&path).token("owner").header("autoxide-tenant", slug).send().await.unwrap();
    let status = answer.status_code().as_u16();
    let body = answer.json();
    if status != 200 {
        return (status, Vec::new(), body["code"].as_str().map(str::to_owned));
    }
    let data = body["data"].as_array().unwrap();
    let items = data
        .iter()
        .map(|item| {
            (item["id"].as_str().unwrap().parse().unwrap(), item["deleted"].as_bool().unwrap())
        })
        .collect();
    let last = data.last().map(|item| item["cursor"].as_str().unwrap().to_owned());
    (status, items, last)
}

/// Thiết bị đồng bộ ngoại tuyến đã có con trỏ không bị bỏ sót qua tách / gộp (dòng thay đổi chép sang giữ ID cũ hơn
/// con trỏ; bản ghi lâu không sửa thì không còn dòng nào): con trỏ cũ hơn lần tách / gộp nhận 410
/// `sync_cursor_expired` ở cả khách nguồn lẫn khách nhận — thiết bị tải lại từ đầu. Đọc lại không con trỏ thì bắt đầu
/// sau mốc, và con trỏ trả ra không cũ hơn mốc: thiết bị vừa tải lại không bị đẩy về tải lại lần nữa.
#[tokio::test]
async fn device_cursor_must_reload_after_split_and_merge() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"code": "store", "name": "Store"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let root = tenant(&app, "a").await.id().as_uuid();
        let north = unit(&app, root, "North").await;
        let shop = unit(&app, north, "North shop").await;
        for (org, title) in [(north, "North plan"), (shop, "Shop"), (root, "Head office plan")] {
            note(&app, org, title).await;
        }
        settle(&app).await;
        // Thiết bị đã đồng bộ tới lúc này: con trỏ sau mọi dòng thay đổi.
        let synced = Uuid::now_v7().to_string();
        assert_eq!(changes(&app, "a", Some(&synced)).await.0, 200);

        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        settle(&app).await;
        let expired = (410, Vec::new(), Some("sync_cursor_expired".to_owned()));
        assert_eq!(changes(&app, "a", Some(&synced)).await, expired, "split: the source");
        // Khách mới cũng có mốc (người dùng đi theo nhánh mang con trỏ của luồng cũ); `owner` không đọc được khách đó.
        let moved = tenant(&app, "a-north").await;
        assert_eq!(count(moved.database(), "notes_changes", ("record_id", started.id)).await, 1);
        let source = tenant(&app, "a").await;
        assert_eq!(count(source.database(), "notes_changes", ("record_id", started.id)).await, 1);

        // Tải lại: đọc không con trỏ bắt đầu sau mốc (danh sách vừa tải đã có mọi thứ trước đó); ghi chú mới hiện ra,
        // và con trỏ của nó dùng tiếp được, không bị 410 nữa.
        let (status, items, _) = changes(&app, "a", None).await;
        assert_eq!((status, items), (200, Vec::new()));
        note(&app, root, "After the split").await;
        let (status, items, cursor) = changes(&app, "a", None).await;
        assert_eq!((status, items.len()), (200, 1), "{items:?}");
        let (status, _, _) = changes(&app, "a", cursor.as_deref()).await;
        assert_eq!(status, 200);
        // Bước dọn chạy lại (lượt bị ngắt sau khi commit): không ghi mốc thứ hai, con trỏ của thiết bị vừa tải lại vẫn
        // dùng được (không bị 410 oan).
        let again = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("state"), "switched")
            .and_where(Expr::col(Alias::new("id")).eq(started.id))
            .to_owned();
        source.database().write().execute(&again).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        settle(&app).await;
        assert_eq!(count(source.database(), "notes_changes", ("record_id", started.id)).await, 1);
        assert_eq!(changes(&app, "a", cursor.as_deref()).await.0, 200);

        // Gộp nhánh về: con trỏ của khách nhận lấy trước lần gộp cũng phải tải lại.
        let synced = Uuid::now_v7().to_string();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch comes back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root));
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        assert_eq!(changes(&app, "a", Some(&synced)).await, expired, "merge: the receiving tenant");
        let (status, _, _) = changes(&app, "a", None).await;
        assert_eq!(status, 200);
    })
    .await
    .unwrap();
}

/// Tạo nút `name` dưới `parent` ở khách `slug`.
async fn unit_in(app: &TestApp, slug: &str, parent: Uuid, name: &str) -> Uuid {
    let body = json!({"parent_id": parent, "unit_type": "store", "name": name});
    let answer = app
        .post("/api/v1/organizations/units")
        .token("owner")
        .header("autoxide-tenant", slug)
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().parse().unwrap()
}

/// Tách vào database điều khiển (placement `main`): khách con `c` (database riêng) tách nhánh `north` thành khách gốc
/// mới ở `main`. Bước `switch` giữ transaction ghi của `main`; trước đây nó còn đọc nút của nhánh qua pool ghi của
/// database đích — chính `main` — nên trên SQLite (pool ghi một kết nối) lượt tách treo tới hết giờ chờ kết nối.
#[tokio::test]
async fn split_into_the_control_database() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .child_tenant("c", "a", true)
            .principal_in("c", "owner", Principal::with_all_permissions(Uuid::from_u128(2)));
        builder = with_modules(builder);
        let app = builder.build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let (a, c) = (tenant(&app, "a").await, tenant(&app, "c").await);
        assert_ne!(a.placement(), c.placement(), "the child has its own database");
        let main = a.database().clone();
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "c")
            .json(json!({"code": "store", "name": "Store"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let child = c.id().as_uuid();
        let north = unit_in(&app, "c", child, "North").await;
        let shop = unit_in(&app, "c", north, "North shop").await;
        set_time_zone(&app, "c", north, "Asia/Ho_Chi_Minh").await;
        set_time_zone(&app, "c", shop, "Asia/Bangkok").await;
        settle(&app).await;

        let split = RelocationInput::new(
            RelocationKind::Split,
            "c".to_owned(),
            "The north branch becomes its own company on the main database.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("c-north".to_owned()))
        .name(Some("C North".to_owned()))
        .placement(Some("main".to_owned()))
        .keep_parent(false);
        let started = service.start(Actor::system(), &split, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        settle(&app).await;
        let moved = tenant(&app, "c-north").await;
        assert_eq!(moved.id().as_uuid(), north);
        assert_eq!(moved.placement(), a.placement(), "the new tenant is on the control database");
        // Hai nút của nhánh và cài đặt của chúng đi theo sang `main`.
        assert_eq!(count(&main, "organizations_unit", ("tenant_id", north)).await, 2);
        assert_eq!(count(&main, SETTINGS, ("tenant_id", north)).await, 2);
        checks_pass(&app).await;
    })
    .await
    .unwrap();
}
