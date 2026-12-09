//! Thông báo (bước 37 phần B) trên chương trình thật: thông báo của nền tảng tới quản trị viên
//! mọi khách (quản trị viên thật của `auth`), module khác báo quản trị viên của một khách nêu bằng ID qua
//! `Notifier`, xoá tài khoản thì xoá hộp thư. Chạy trên cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use uuid::Uuid;

const OPS: [&str; 2] = ["notifications.platform_notices.send", "kernel.tenants.read"];

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-notifications-{}", Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("acme")
        .tenant("beta")
        .user("ops", 1, &OPS)
        .user_in("acme", "owner", 2, &["notifications.platform_notices.send"]);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Tài khoản thật trong khách `tenant`.
async fn account(app: &TestApp, tenant: &TenantContext, email: &str, admin: bool) -> Uuid {
    let account = NewAccount::new(email.to_owned(), email.to_owned()).admin(admin);
    app.api::<dyn Accounts>().unwrap().create(tenant, account).await.unwrap().id
}

/// Chạy job và phát event tới khi hết việc.
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        loop {
            let sent = dispatcher.run_once().await.unwrap();
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            break;
        }
    }
}

/// (người nhận, loại) của hộp thư khách `tenant`.
async fn inbox(tenant: &TenantContext) -> Vec<(Uuid, String)> {
    let connection = tenant.database().read();
    let rows = connection
        .query_all_raw(autoxide_kernel::database::statement(
            connection.get_database_backend(),
            if connection.get_database_backend() == sea_orm::DbBackend::Postgres {
                "SELECT user_id, kind FROM notifications_inbox WHERE tenant_id = $1 ORDER BY id"
            } else {
                "SELECT user_id, kind FROM notifications_inbox WHERE tenant_id = ? ORDER BY id"
            },
            [tenant.id().as_uuid().into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.try_get::<Uuid>("", "user_id").unwrap(),
                row.try_get::<String>("", "kind").unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn thong_bao_nen_tang_toi_quan_tri_vien_moi_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let beta = app.tenant("beta").await.unwrap();
        let acme_admin = account(&app, &acme, "admin@acme.example", true).await;
        let acme_staff = account(&app, &acme, "staff@acme.example", false).await;
        let beta_admin = account(&app, &beta, "admin@beta.example", true).await;
        let notice = json!({"category": "transactional", "title": "Maintenance", "body": "Sunday 02:00 to 03:00."});

        // Có permission nhưng không phải nhân sự nền tảng: bị chặn.
        let (status, problem) =
            call(&app, Method::POST, "/notifications/platform-notices", "owner", Some(notice.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "tenant_platform_only");
        let (status, queued) = call(&app, Method::POST, "/notifications/platform-notices", "ops", Some(notice)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        settle(&app).await;
        settle(&app).await;

        assert_eq!(inbox(&acme).await, [(acme_admin, "notifications.platform_notice".to_owned())]);
        assert!(!inbox(&acme).await.iter().any(|(user, _)| *user == acme_staff));
        assert_eq!(inbox(&beta).await, [(beta_admin, "notifications.platform_notice".to_owned())]);
    })
    .await
    .unwrap();
}

/// Loại tin của module "khác" trong test: bọc `NotificationTemplate::new` để `cargo xtask check` không đòi bản dịch.
const fn template(
    key: &'static str,
    title: &'static str,
    body: &'static str,
    short: &'static str,
) -> NotificationTemplate {
    NotificationTemplate::new(key, title, body, short)
}

const LIMIT_REACHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    template("e2e.limit_reached", "Limit reached", "Your tenant reached a limit.", "Limit reached"),
);

/// Module khác báo quản trị viên của một khách nêu bằng ID (như việc của nền tảng báo khách): tin ghi ở đúng khách
/// đó, chỉ tới quản trị viên, gọi lại cùng khoá không gửi trùng.
#[tokio::test]
async fn module_khac_bao_quan_tri_vien_cua_mot_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let beta = app.tenant("beta").await.unwrap();
        let admin = account(&app, &acme, "admin@acme.example", true).await;
        account(&app, &acme, "staff@acme.example", false).await;
        account(&app, &beta, "admin@beta.example", true).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(LIMIT_REACHED).unwrap();
        let notice = || {
            Notification::new(LIMIT_REACHED.key(), Recipient::TenantAdmins, json!({}), "limit-1")
        };
        let outcome = notifier.notify(acme.id(), notice()).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 1, "{outcome:?}");
        settle(&app).await;
        assert_eq!(inbox(&acme).await, [(admin, "e2e.limit_reached".to_owned())]);
        assert!(inbox(&beta).await.is_empty());
        // Gọi lại cùng khoá chống trùng: không gửi thêm.
        notifier.notify(acme.id(), notice()).await.unwrap();
        settle(&app).await;
        assert_eq!(inbox(&acme).await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_tai_khoan_thi_xoa_hop_thu_va_tuy_chon() {
    TestDatabase::run(async |test| {
        let mut builder = TestApp::builder(test)
            .setting(
                "AUTOXIDE_MAIL_FILE_DIR",
                &std::env::temp_dir()
                    .join(format!("autoxide-mail-{}", Uuid::now_v7()))
                    .display()
                    .to_string(),
            )
            .user("manager", 1, &["auth.users.manage"]);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let platform = app.default_tenant();
        let user = account(&app, &platform, "leaving@example.com", false).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        let notice = Notification::new(
            "notifications.platform_notice",
            Recipient::User(user),
            json!({"title": "Hello", "body": "Welcome."}),
            "welcome-1",
        );
        notifier.notify(DEFAULT_TENANT, notice).await.unwrap();
        settle(&app).await;
        assert_eq!(inbox(&platform).await.len(), 1);

        let (status, body) =
            call(&app, Method::DELETE, &format!("/auth/users/{user}"), "manager", None).await;
        assert!(status.is_success(), "{status} {body}");
        settle(&app).await;
        assert!(inbox(&platform).await.is_empty());
    })
    .await
    .unwrap();
}
