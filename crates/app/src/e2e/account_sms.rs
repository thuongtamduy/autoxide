//! SMS tới tài khoản trên chương trình thật (`auth`, `notifications` thật; bộ gửi SMS giả), cả SQLite và Postgres:
//! quản trị viên đặt số đã xác minh cho người dùng → tin có kênh `sms` tới đúng số; gỡ số → `no_address`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READY: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Sms],
    NotificationTemplate::new(
        "shop.ready",
        "Ready",
        "Order {code} is ready.",
        "Order {code} ready",
    ),
);

async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    for _ in 0..6 {
        if worker.run_once().await.unwrap() == 0 {
            return;
        }
    }
}

async fn staff(app: &TestApp, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .request(method, &format!("/api/v1{uri}"))
        .token("staff")
        .json(body)
        .send()
        .await
        .unwrap();
    let status = answer.status_code();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (status, body)
}

#[tokio::test]
async fn sms_toi_so_da_xac_minh_cua_tai_khoan_that() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-account-sms-{}", Uuid::now_v7()));
        let sms = Arc::new(FakeSmsSender::new());
        let sender: Arc<dyn SmsSender> = sms.clone();
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)))
            .provide::<dyn SmsSender>(sender);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(READY).unwrap();

        let body = json!({"email": "lan@example.com", "name": "Lan"});
        let (status, created) = staff(&app, Method::POST, "/auth/users", body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let user: Uuid = created["data"]["id"].as_str().unwrap().parse().unwrap();
        let notify = |key: &'static str| {
            let notifier = notifier.clone();
            let tenant = app.default_tenant().id();
            async move {
                let notification = Notification::new(
                    READY.key(),
                    Recipient::User(user),
                    json!({"code": "A1"}),
                    key,
                );
                notifier.notify(tenant, notification).await.unwrap()
            }
        };

        // Chưa có số: không SMS.
        notify("before").await;
        settle(&app).await;
        assert!(sms.sent.lock().unwrap().is_empty());

        let body = json!({"phone": "+84912345678"});
        let (status, set) =
            staff(&app, Method::PUT, &format!("/auth/users/{user}/phone"), body).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        notify("after").await;
        settle(&app).await;
        assert_eq!(sms.last_text("+84912345678").as_deref(), Some("Order A1 ready"));
        assert_eq!(sms.sent.lock().unwrap().len(), 1);

        // Gỡ số: tin sau không có SMS.
        let (status, _) =
            staff(&app, Method::DELETE, &format!("/auth/users/{user}/phone"), Value::Null).await;
        assert!(status.is_success(), "{status}");
        notify("removed").await;
        settle(&app).await;
        assert_eq!(sms.sent.lock().unwrap().len(), 1);
        let (status, log) =
            staff(&app, Method::GET, "/notifications/messages?channel=sms&limit=10", Value::Null)
                .await;
        assert_eq!(status, StatusCode::OK, "{log}");
        let rows = log["data"].as_array().unwrap();
        let state = |key: &str| {
            let row = rows.iter().find(|row| row["dedupe_key"] == key).unwrap();
            (
                row["status"].as_str().unwrap().to_owned(),
                row["skip_reason"].as_str().unwrap().to_owned(),
            )
        };
        assert_eq!(state("after"), ("sent".to_owned(), String::new()));
        for key in ["before", "removed"] {
            assert_eq!(state(key), ("skipped".to_owned(), "no_address".to_owned()), "{key}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
