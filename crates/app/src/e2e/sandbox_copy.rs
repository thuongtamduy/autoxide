//! Sao cấu hình vào sandbox (bước 38), mọi module thật: cài đặt không bí mật, role, mẫu thông báo đang dùng sang
//! sandbox; người dùng thì không. Bản ghi của module thử [`trial`](super::usable::trial) được sao với ID mới và nối
//! với bản gốc trong bảng nối của kernel. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use std::time::Duration;

use super::usable::trial;

const OWNER: [&str; 6] = [
    "notifications.templates.manage",
    "kernel.sandboxes.manage",
    "kernel.sandboxes.read",
    "kernel.settings.manage",
    "trial.write",
    "auth.roles.manage",
];

async fn app(test: &TestDatabase, store: Arc<trial::Store>) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-sandbox-copy-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("shop")
        .user_in("shop", "owner", 2, &OWNER)
        .module(trial::module(store));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{path}")).token("owner");
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    let body = if response.body().is_empty() { Value::Null } else { response.json() };
    (status, body)
}

async fn settle(app: &TestApp) {
    let worker = app.modules().worker(8).unwrap().blocked_delay(Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..5 {
        let ran = worker.run_once().await.unwrap();
        let delivered = dispatcher.run_once().await.unwrap();
        if ran == 0 && delivered == 0 {
            break;
        }
    }
}

async fn count(tenant: &TenantContext, sql: &str) -> i64 {
    let read = tenant.database().read();
    let row = read
        .query_one_raw(autoxide_kernel::database::statement(
            read.get_database_backend(),
            sql,
            [tenant.id().as_uuid().into()],
        ))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

#[tokio::test]
async fn sao_cau_hinh_vao_sandbox() {
    TestDatabase::run(async |test| {
        let store = Arc::new(trial::Store::default());
        let app = app(test, store.clone()).await;
        let shop = app.tenant("shop").await.unwrap();

        // Cấu hình của khách thật: cài đặt, role, mẫu thông báo, hai bản ghi đang dùng.
        let (status, _) = call(
            &app,
            Method::PUT,
            "/kernel/settings/kernel.business_model",
            Some(json!({"value": "chain"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let role = json!({"name": "editor", "permissions": ["trial.write"]});
        let (status, created) = call(&app, Method::POST, "/auth/roles", Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let template = "/notifications/templates/notifications.job_finished/in_app/en";
        let draft =
            json!({"subject": "{{ label }} done", "body_text": "{{ label }}: {{ status }}"});
        let (status, saved) =
            call(&app, Method::PUT, &format!("{template}/draft"), Some(draft)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (status, saved) = call(&app, Method::POST, &format!("{template}/publish"), None).await;
        assert!(status.is_success(), "{saved}");
        let about = store.add(shop.id(), "About");
        store.add(shop.id(), "Team");

        let path = format!("/kernel/tenants/{}/sandboxes", shop.id());
        let (status, created) = call(&app, Method::POST, &path, Some(json!({"name": "Try"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        let sandbox =
            app.registry().tenant(TenantId::from_uuid(id.parse().unwrap())).await.unwrap();

        // sao_cau_hinh_khong_sao_du_lieu_ca_nhan: cài đặt, role, mẫu, bản ghi có; người dùng thì không.
        let settings = "SELECT COUNT(*) AS n FROM kernel_tenant_settings WHERE tenant_id = $1 \
                        AND name = 'kernel.business_model' AND value = 'chain'";
        assert_eq!(count(&sandbox, settings).await, 1);
        let roles = "SELECT COUNT(*) AS n FROM auth_role WHERE tenant_id = $1 AND name = 'editor'";
        assert_eq!(count(&sandbox, roles).await, 1);
        let live = "SELECT COUNT(*) AS n FROM notifications_template_live WHERE tenant_id = $1";
        assert_eq!(count(&sandbox, live).await, 1, "mẫu đang dùng đã sao và xuất bản");
        let users = "SELECT COUNT(*) AS n FROM auth_user WHERE tenant_id = $1";
        assert_eq!(count(&sandbox, users).await, 0);
        let copies = store.items(sandbox.id());
        assert_eq!(copies.len(), 2, "{copies:?}");
        let copied_about = copies.iter().find(|item| item.title == "About").unwrap().id;
        assert_ne!(copied_about, about, "bản sao có ID mới");
        // Bảng nối của kernel giữ mỗi bản sao: chạy lại job sao không sao hai lần.
        let links = "SELECT COUNT(*) AS n FROM kernel_sandbox_links WHERE tenant_id = $1 \
                     AND kind = 'trial.item'";
        assert_eq!(count(&sandbox, links).await, 2);
    })
    .await
    .unwrap();
}
