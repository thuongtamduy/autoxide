//! SMS tới tài khoản trên chương trình thật (`auth`, `notifications` thật; bộ gửi SMS giả), cả SQLite và Postgres:
//! quản trị viên đặt số đã xác minh cho người dùng → tin có kênh `sms` tới đúng số; gỡ số → `no_address`.

use std::sync::Arc;

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::push::{MobilePushSender, WebPushSender};
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{
    FakeMobilePushSender, FakePlans, FakeSmsSender, FakeWebPushSender, TestApp, TestDatabase,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::usable::kit::login_in;

const PASSWORD: &str = "a long password for lan 1";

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

/// Bộ nối SMS và đẩy là một module cắm thêm, như ở repo riêng.
struct Senders(Arc<FakeSmsSender>);

impl Module for Senders {
    fn manifest(&self) -> Manifest {
        Manifest::new("senders", "Test module: outside senders.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn SmsSender>(self.0.clone())?;
        context.provide::<dyn WebPushSender>(Arc::new(FakeWebPushSender::new()))?;
        context.provide::<dyn MobilePushSender>(Arc::new(FakeMobilePushSender::new()))
    }
}

/// Gói của khách không có module bộ nối: khách đó không gửi được SMS nào qua nó — mã xác minh số điện thoại báo như máy chủ chưa
/// cắm bộ nối, thông báo bỏ kênh `sms` với lý do rõ. Khách khác trên cùng máy chủ không bị ảnh hưởng.
#[tokio::test]
async fn bo_noi_ngoai_goi_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-account-sms-{}", Uuid::now_v7()));
        let (sms, plans) = (Arc::new(FakeSmsSender::new()), FakePlans::default());
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .tenant("with")
            .tenant("without")
            .plans(&plans);
        for slug in ["with", "without"] {
            let boss = Principal::with_all_permissions(Uuid::now_v7());
            builder = builder.principal_in(slug, &format!("boss-{slug}"), boss);
        }
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        // Đăng ký SAU cùng, như bộ nối ở repo riêng ghép vào cuối.
        let app = builder.module(Senders(sms.clone())).build().await.unwrap();
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(READY).unwrap();
        let without = app.tenant("without").await.unwrap();
        plans.set_modules(without.id(), &["privacy"]);
        for (slug, sent) in [("with", true), ("without", false)] {
            let tenant = app.tenant(slug).await.unwrap();
            let lan = NewAccount::new("lan@example.com".to_owned(), "Lan")
                .password(Some(PASSWORD.to_owned()));
            let lan = app.api::<dyn Accounts>().unwrap().create(&tenant, lan).await.unwrap().id;
            let token = login_in(&app, slug, "lan@example.com", PASSWORD).await;
            let call = async |method: Method, uri: String, token: &str, body: Value| {
                let request = app.request(method, &format!("/api/v1{uri}")).token(token);
                request.header("autoxide-tenant", slug).json(body).send().await.unwrap()
            };
            let phone = || json!({"phone": "+84912345678"});
            let answer = call(Method::PUT, "/auth/me/phone".to_owned(), &token, phone()).await;
            let code = answer.json()["code"].as_str().unwrap_or_default().to_owned();
            let expected = if sent { (200, "") } else { (503, "auth.sms_unavailable") };
            assert_eq!((answer.status_code().as_u16(), code.as_str()), expected, "{slug}");

            // Số do quản trị viên đặt: thông báo gửi được khi có bên gửi.
            let boss = format!("boss-{slug}");
            let set = format!("/auth/users/{lan}/phone");
            let set = call(Method::PUT, set, &boss, phone()).await;
            assert_eq!(set.status_code(), StatusCode::OK, "{}", set.text());
            let ready = Notification::new(
                READY.key(),
                Recipient::User(lan),
                json!({"code": "A1"}),
                format!("ready-{slug}"),
            );
            notifier.notify(tenant.id(), ready).await.unwrap();
            settle(&app).await;
            let log = "/notifications/messages?channel=sms&limit=10".to_owned();
            let log = call(Method::GET, log, &boss, Value::Null).await.json();
            let row = &log["data"][0];
            let expected = if sent { ("sent", "") } else { ("skipped", "channel_disabled") };
            let seen = (row["status"].as_str().unwrap(), row["skip_reason"].as_str().unwrap());
            assert_eq!(seen, expected, "{slug}: {log}");
        }
        // Mã xác minh và thông báo của khách có bộ nối; không gì của khách kia.
        assert_eq!(sms.sent.lock().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
