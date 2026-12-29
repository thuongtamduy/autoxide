//! Event của khách về dòng ở database điều khiển (đổi trạng thái khách, tên miền): ghi cùng transaction với thay đổi, dù
//! database riêng của khách có trả lời hay không. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::database::Database;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::TenantDomains;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::{Value, json};
use uuid::Uuid;

const OPERATOR: u128 = 1;

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
        // `a` ở `main` (database điều khiển), `far` ở database riêng.
        .tenant("a")
        .tenant_dedicated("far")
        .user("platform", OPERATOR, &["kernel.tenants.read", "kernel.tenants.manage"])
        .user_in("a", "admin-a", 2, &["kernel.domains.manage"])
        .user_in("far", "admin-far", 3, &["kernel.domains.manage"])
        .build()
        .await
        .unwrap()
}

async fn execute(database: &Database, sql: &str) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(sql).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Bảng event không ghi được: như database của placement không trả lời.
async fn break_events(database: &Database) {
    execute(database, "ALTER TABLE kernel_events RENAME TO kernel_events_away").await;
}

async fn mend_events(database: &Database) {
    execute(database, "ALTER TABLE kernel_events_away RENAME TO kernel_events").await;
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, path).token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let body = if answer.text().is_empty() { Value::Null } else { answer.json() };
    (status, body)
}

type Recorded = (String, Option<Uuid>, Option<String>, String, Option<String>);

/// `(tên, người làm, chủ thể, payload, id request)` của các event `kernel.%` của khách `tenant` ở `database`.
async fn events(database: &Database, tenant: Uuid) -> Vec<Recorded> {
    all_tenants(database)
        .read_latest()
        .sql(
            "SELECT name, actor_user_id, subject, payload, request_id FROM kernel_events \
             WHERE tenant_id = :owner ORDER BY id",
        )
        .bind("owner", tenant)
        .all()
        .await
        .unwrap()
}

/// `(tên job ghi nợ còn chờ, số lần đã chạy)`.
async fn owed(app: &TestApp) -> Vec<(Option<Timestamp>, i32)> {
    all_tenants(app.database())
        .read_latest()
        .sql(
            "SELECT completed_at, attempts FROM kernel_jobs \
             WHERE kind = 'kernel.record_tenant_event' ORDER BY id",
        )
        .all()
        .await
        .unwrap()
}

/// Payload của job ghi nợ duy nhất, lúc nó chưa xong (xong thì kernel xoá payload).
pub(super) async fn payload_owed(control: &Database) -> String {
    let rows = all_tenants(control)
        .read_latest()
        .sql("SELECT payload FROM kernel_jobs WHERE kind = 'kernel.record_tenant_event'")
        .all::<(String,)>()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    rows[0].0.clone()
}

/// Đưa job ghi nợ về như lúc chưa đánh dấu xong, tới hạn ngay.
pub(super) async fn run_again(control: &Database, payload: &str) {
    let tx = all_tenants(control).begin_write().await.unwrap();
    tx.sql(
        "UPDATE kernel_jobs SET completed_at = NULL, payload = :payload, run_at = created_at \
         WHERE kind = 'kernel.record_tenant_event'",
    )
    .bind("payload", payload.to_owned())
    .execute()
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Chạy mọi job tới hạn, kể cả job đang chờ thử lại.
async fn run_jobs(app: &TestApp) {
    execute(
        app.database(),
        "UPDATE kernel_jobs SET run_at = created_at WHERE completed_at IS NULL",
    )
    .await;
    let worker = app.modules().worker(8).unwrap();
    while worker.run_once().await.unwrap() > 0 {}
}

async fn status_of(app: &TestApp, tenant: Uuid) -> String {
    let rows = all_tenants(app.database())
        .read_latest()
        .sql("SELECT status FROM kernel_tenants WHERE id = :id")
        .bind("id", tenant)
        .all::<(String,)>()
        .await
        .unwrap();
    rows[0].0.clone()
}

/// Placement của khách hỏng, nhân sự nền tảng tạm khoá khách: lệnh thành công, và nhật ký của khách có ai khoá, vì sao,
/// từ request nào khi placement sống lại — đúng một lần dù job chạy lại.
#[tokio::test]
async fn khoa_khach_khi_placement_hong_van_ghi_ai_khoa_va_ly_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let far = app.tenant("far").await.unwrap();
        let (id, home) = (far.id().as_uuid(), far.database().clone());
        break_events(&home).await;

        let (status, body) = call(
            &app,
            Method::PATCH,
            &format!("/api/v1/kernel/tenants/{id}"),
            "platform",
            Some(json!({"status": "suspended", "reason": "Unpaid invoices"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["status"], "suspended");
        assert_eq!(status_of(&app, id).await, "suspended");

        // Placement còn hỏng: job thử và chờ, chưa mất.
        run_jobs(&app).await;
        let waiting = owed(&app).await;
        assert_eq!(waiting.len(), 1);
        assert!(waiting[0].0.is_none() && waiting[0].1 >= 1, "{waiting:?}");

        let owed_payload = payload_owed(app.database()).await;
        mend_events(&home).await;
        run_jobs(&app).await;
        let recorded = events(&home, id).await;
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        let (name, actor, subject, payload, request) = &recorded[0];
        assert_eq!(name, "kernel.tenant_updated");
        assert_eq!(*actor, Some(Uuid::from_u128(OPERATOR)));
        assert_eq!(*subject, Some(format!("kernel.tenant:{id}")));
        assert!(request.is_some(), "nguồn request đi theo event");
        let payload: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(payload["reason"], "Unpaid invoices");
        assert_eq!(
            (payload["before"]["status"].as_str(), payload["after"]["status"].as_str()),
            (Some("active"), Some("suspended"))
        );

        // Job chạy lại (tiến trình chết trước khi đánh dấu xong): không ghi hai lần.
        run_again(app.database(), &owed_payload).await;
        run_jobs(&app).await;
        assert_eq!(events(&home, id).await.len(), 1);
        assert!(
            owed(&app).await[0].0.is_some(),
            "lần chạy lại xong, không trượt mãi vì trùng khoá"
        );
    })
    .await
    .unwrap();
}

/// Khách đang được dựng: job chờ (không tính lần chạy). Khách đã xoá hẳn: event bỏ.
#[tokio::test]
async fn event_no_cho_khach_dang_dung_va_bo_khi_khach_khong_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let far = app.tenant("far").await.unwrap();
        let (id, home) = (far.id().as_uuid(), far.database().clone());
        let url = format!("/api/v1/kernel/tenants/{id}");
        let rename = |name: &str| Some(json!({"name": name}));
        let (status, body) = call(&app, Method::PATCH, &url, "platform", rename("One")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let set = |status: &str| {
            format!("UPDATE kernel_tenants SET status = '{status}' WHERE slug = 'far'")
        };
        execute(app.database(), &set("provisioning")).await;
        run_jobs(&app).await;
        assert_eq!(events(&home, id).await.len(), 0);
        let waiting = owed(&app).await;
        assert!(waiting[0].0.is_none(), "{waiting:?}");
        execute(app.database(), &set("active")).await;
        run_jobs(&app).await;
        assert_eq!(events(&home, id).await.len(), 1);

        let (status, _) = call(&app, Method::PATCH, &url, "platform", rename("Two")).await;
        assert_eq!(status, StatusCode::OK);
        execute(app.database(), &set("deleted")).await;
        run_jobs(&app).await;
        assert_eq!(events(&home, id).await.len(), 1);
        assert!(owed(&app).await.iter().all(|(completed, _)| completed.is_some()));
        execute(app.database(), &set("active")).await;
    })
    .await
    .unwrap();
}

/// Không ghi được event thì thay đổi cũng không có: trạng thái không bao giờ đổi mà thiếu nhật ký.
#[tokio::test]
async fn khong_ghi_duoc_event_thi_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap().id().as_uuid();
        let domains = "/api/v1/kernel/domains";
        let add = |domain: &str| Some(json!({"domain": domain}));
        let (_, kept) = call(&app, Method::POST, domains, "admin-a", add("kept.test")).await;
        let (_, ready) = call(&app, Method::POST, domains, "admin-a", add("ready.test")).await;
        let record = &ready["data"]["record"];
        app.dns().set_txt(record["name"].as_str().unwrap(), &[record["value"].as_str().unwrap()]);
        let kept = format!("{domains}/{}", kept["data"]["id"].as_str().unwrap());
        let ready = format!("{domains}/{}", ready["data"]["id"].as_str().unwrap());
        break_events(app.database()).await;

        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        let suspend = Some(json!({"status": "suspended"}));
        let url = format!("/api/v1/kernel/tenants/{a}");
        assert_eq!(call(&app, Method::PATCH, &url, "platform", suspend).await.0, failed);
        assert_eq!(status_of(&app, a).await, "active");
        assert_eq!(call(&app, Method::POST, domains, "admin-a", add("new.test")).await.0, failed);
        assert_eq!(call(&app, Method::DELETE, &kept, "admin-a", None).await.0, failed);
        let verify = format!("{ready}/verify");
        assert_eq!(call(&app, Method::POST, &verify, "admin-a", None).await.0, failed);
        let rows = || async {
            all_tenants(app.database())
                .read_latest()
                .sql("SELECT domain, status FROM kernel_tenant_domains ORDER BY domain")
                .all::<(String, String)>()
                .await
                .unwrap()
        };
        let pending = |name: &str| (name.to_owned(), "pending".to_owned());
        assert_eq!(rows().await, [pending("kept.test"), pending("ready.test")]);

        // Job hết hạn: cũng vậy; bảng sống lại thì lượt sau làm trọn cả hai việc.
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_tenant_domains SET updated_at = :old WHERE domain = 'kept.test'")
            .bind("old", Timestamp::now() - jiff::SignedDuration::from_hours(24 * 30))
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let service = app.api::<TenantDomains>().unwrap();
        assert!(service.check_pending(app.database()).await.is_err());
        assert_eq!(rows().await, [pending("kept.test"), pending("ready.test")]);
        mend_events(app.database()).await;
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 2);
        let recorded = events(app.database(), a).await;
        let names: Vec<&str> = recorded.iter().map(|event| event.0.as_str()).collect();
        assert_eq!(names[..2], ["kernel.domain_added", "kernel.domain_added"]);
        let mut late = names[2..].to_vec();
        late.sort_unstable();
        assert_eq!(late, ["kernel.domain_failed", "kernel.domain_verified"]);
    })
    .await
    .unwrap();
}

/// Tên miền của khách ở placement hỏng: thêm, xác minh, gỡ đều được, event tới database của khách sau, đúng thứ tự.
#[tokio::test]
async fn ten_mien_cua_khach_o_placement_hong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let far = app.tenant("far").await.unwrap();
        let (id, home) = (far.id().as_uuid(), far.database().clone());
        break_events(&home).await;
        let domains = "/api/v1/kernel/domains";
        let body = Some(json!({"domain": "far.test"}));
        let (status, added) = call(&app, Method::POST, domains, "admin-far", body).await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
        let record = &added["data"]["record"];
        app.dns().set_txt(record["name"].as_str().unwrap(), &[record["value"].as_str().unwrap()]);
        let service = app.api::<TenantDomains>().unwrap();
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 1);
        let url = format!("{domains}/{}", added["data"]["id"].as_str().unwrap());
        let (status, body) = call(&app, Method::DELETE, &url, "admin-far", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        mend_events(&home).await;
        run_jobs(&app).await;
        let recorded = events(&home, id).await;
        let names: Vec<&str> = recorded.iter().map(|event| event.0.as_str()).collect();
        assert_eq!(
            names,
            ["kernel.domain_added", "kernel.domain_verified", "kernel.domain_revoked"]
        );
        assert_eq!(recorded[1].1, None, "job của hệ thống xác minh");
        assert_eq!(recorded[2].1, Some(Uuid::from_u128(3)));
    })
    .await
    .unwrap();
}
