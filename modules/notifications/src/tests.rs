//! Test của module `notifications` qua REST và trait công bố (cả SQLite và Postgres): email + hộp thư,
//! chống trùng, tuỳ chọn nhận (bảo mật không tắt được), mẫu tin bảo mật không thay được, đẩy bị mất thì xoá
//! đăng ký, thông báo của nền tảng, giới hạn mỗi giờ, permission kiểm trước khi tra. Người dùng và quản trị viên
//! là bản giả (test của module không dựng module khác); đi qua module thật ở `crates/app/src/e2e/notifications.rs`.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_testkit::FakeMailer;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use autoxide_auth::api::{TenantAdmins, User, Users};
use autoxide_kernel::access::Realm;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::push::{MobilePushSender, WebPushSender};
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::all_tenants;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{
    FakeMobilePushSender, FakeSmsSender, FakeWebPushSender, TestApp, TestDatabase,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
    SkipReason,
};

mod consent;
mod dedupe;
mod dedupe_probe;
mod email;
mod email_access;
mod emergency;
mod group;
mod inbox;
mod incidents;
mod latest;
mod links;
mod list_plan;
mod listeners;
mod mobile;
mod privacy_outcome;
mod purge;
mod request_links;
mod schedule;
mod support_requests;
mod templates;
mod tools;
mod unsubscribe;
mod unverified;
mod web_push;

// Bọc `NotificationTemplate::new` để `cargo xtask check` không đòi bản dịch cho loại chỉ có trong test.
const fn template(
    key: &'static str,
    title: &'static str,
    body: &'static str,
    short: &'static str,
) -> NotificationTemplate {
    NotificationTemplate::new(key, title, body, short)
}

const ADMIN_PERMISSIONS: &[&str] = &[
    "notifications.send",
    "notifications.send_external",
    "notifications.messages.read",
    "notifications.templates.manage",
    "notifications.branding.manage",
];

const SHIPPED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    template(
        "shop.order_shipped",
        "Order {code} shipped",
        "Your order {code} is on its way.",
        "Order {code} shipped",
    ),
);

const SIGN_IN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email, Channel::InApp],
    template("shop.new_sign_in", "New sign-in", "Someone signed in.", "New sign-in"),
);

const PUSHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::WebPush, Channel::MobilePush],
    template("shop.pushed", "Ping", "Ping body", "Ping"),
);

fn user(id: u128, email: &str) -> User {
    let at = Timestamp::now();
    User::new(Uuid::from_u128(id), email, email, Realm::Staff, at).email_verified_at(Some(at))
}

/// Người dùng chưa xác minh email (ID 6, `bob@example.com`).
const BOB: u128 = 6;

fn unverified(id: u128, email: &str) -> User {
    User::new(Uuid::from_u128(id), email, email, Realm::Staff, Timestamp::now())
}

/// Người dùng và quản trị viên giả.
struct People(HashMap<Uuid, User>);

#[autoxide_kernel::async_trait]
impl Users for People {
    async fn find(&self, _tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        Ok(self.0.get(&id).cloned())
    }
}

#[autoxide_kernel::async_trait]
impl TenantAdmins for People {
    async fn admins(&self, _tenant: &TenantContext) -> Result<Vec<User>, Error> {
        Ok(self.0.values().filter(|user| user.email.starts_with("admin")).cloned().collect())
    }
}

/// Bộ gửi mail giả hỏng được theo ý test (lỗi tạm thời): để thử lại và hết lượt thử.
struct FlakyMailer {
    inner: Arc<FakeMailer>,
    failing: std::sync::atomic::AtomicBool,
}

impl FlakyMailer {
    fn fail(&self, failing: bool) {
        self.failing.store(failing, std::sync::atomic::Ordering::SeqCst);
    }
}

#[autoxide_kernel::async_trait]
impl Mailer for FlakyMailer {
    async fn send(
        &self,
        tenant: &TenantContext,
        mail: autoxide_kernel::unstable::mail::Mail,
    ) -> Result<(), Error> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::internal("mail server down"));
        }
        self.inner.send(tenant, mail).await
    }
}

struct Fixture {
    app: TestApp,
    notifier: Arc<dyn Notifier>,
    mails: Arc<FakeMailer>,
    flaky: Arc<FlakyMailer>,
    web_push: Arc<FakeWebPushSender>,
    /// Endpoint web push đang hỏng tạm thời (dịch vụ đẩy trả lỗi `Unavailable`).
    push_broken: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    mobile_push: Arc<FakeMobilePushSender>,
}

/// Web push giả bọc [`FakeWebPushSender`]: endpoint trong `broken` trả lỗi tạm thời.
struct BrokenWebPush {
    inner: Arc<FakeWebPushSender>,
    broken: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

#[autoxide_kernel::async_trait]
impl WebPushSender for BrokenWebPush {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }

    fn public_key(&self) -> String {
        self.inner.public_key()
    }

    async fn send(
        &self,
        tenant: TenantId,
        subscription: &autoxide_kernel::unstable::push::WebPushSubscription,
        content: &autoxide_kernel::unstable::push::PushContent,
    ) -> Result<autoxide_kernel::unstable::push::PushDelivery, Error> {
        // Endpoint `…/rejected`: dịch vụ đẩy từ chối hẳn (lỗi vĩnh viễn).
        if subscription.endpoint.ends_with("/rejected") {
            return Err(Error::validation(Vec::new()));
        }
        if self.broken.lock().unwrap().contains(&subscription.endpoint) {
            // Lỗi tạm thời (503) có sẵn của kernel: không thêm mã lỗi chỉ có trong test.
            return Err(autoxide_kernel::unstable::push::web_push_disabled());
        }
        self.inner.send(tenant, subscription, content).await
    }
}

async fn fixture_with(test: &TestDatabase, per_hour: &str) -> Fixture {
    fixture_full(test, per_hour, None, false).await
}

/// Như [`fixture_with`], kèm sổ đồng ý (`privacy`) giả nếu có.
async fn fixture_full(
    test: &TestDatabase,
    per_hour: &str,
    consents: Option<Arc<dyn autoxide_privacy::api::Consents>>,
    other_tenant: bool,
) -> Fixture {
    fixture_site(test, per_hour, consents, other_tenant, Some("http://app.example.test")).await
}

/// Như [`fixture_full`], `site` là `AUTOXIDE_HTTP_PUBLIC_URL` của máy chủ (`None`: không đặt).
async fn fixture_site(
    test: &TestDatabase,
    per_hour: &str,
    consents: Option<Arc<dyn autoxide_privacy::api::Consents>>,
    other_tenant: bool,
    site: Option<&str>,
) -> Fixture {
    fixture_extra(test, per_hour, consents, other_tenant, site, Extra::default()).await
}

/// Khoá gốc (site `https`: chuỗi đặc biệt chỉ dùng trong test, không phải secret thật) và gói của khách.
pub(crate) struct Extra {
    pub secret_key: &'static str,
    pub previous_key: Option<&'static str>,
    pub entitlements: Option<Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements>>,
}

impl Default for Extra {
    fn default() -> Self {
        Extra {
            secret_key: "a-configured-secret-that-is-long-enough-0123",
            previous_key: None,
            entitlements: None,
        }
    }
}

/// Như [`fixture_site`], với khoá gốc và gói của khách tuỳ chọn.
async fn fixture_extra(
    test: &TestDatabase,
    per_hour: &str,
    consents: Option<Arc<dyn autoxide_privacy::api::Consents>>,
    other_tenant: bool,
    site: Option<&str>,
    extra: Extra,
) -> Fixture {
    let people = Arc::new(People(HashMap::from([
        (Uuid::from_u128(1), user(1, "admin@example.com")),
        (Uuid::from_u128(2), user(2, "alice@example.com")),
        (Uuid::from_u128(BOB), unverified(BOB, "bob@example.com")),
    ])));
    let mails = Arc::new(FakeMailer::new());
    let sms = Arc::new(FakeSmsSender::new());
    let web_push = Arc::new(FakeWebPushSender::new());
    let mobile_push = Arc::new(FakeMobilePushSender::new());
    let users: Arc<dyn Users> = people.clone();
    let admins: Arc<dyn TenantAdmins> = people;
    let flaky = Arc::new(FlakyMailer { inner: mails.clone(), failing: false.into() });
    let mailer: Arc<dyn Mailer> = flaky.clone();
    let sender: Arc<dyn SmsSender> = sms.clone();
    let push_broken = Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let browser: Arc<dyn WebPushSender> =
        Arc::new(BrokenWebPush { inner: web_push.clone(), broken: push_broken.clone() });
    let mobile: Arc<dyn MobilePushSender> = mobile_push.clone();
    let mut builder = TestApp::builder(test);
    if let Some(consents) = consents {
        builder = builder.provide::<dyn autoxide_privacy::api::Consents>(consents);
    }
    if other_tenant {
        builder = builder.tenant("other");
    }
    if let Some(site) = site {
        builder = builder.setting("AUTOXIDE_HTTP_PUBLIC_URL", site);
        // Site `https` là bản chạy thật: kernel đòi khoá gốc đặt ngoài database (giá trị chỉ dùng trong test).
        if site.starts_with("https://") {
            builder = builder.setting("AUTOXIDE_SECRET_KEY", extra.secret_key);
            if let Some(previous) = extra.previous_key {
                builder = builder.setting("AUTOXIDE_SECRET_KEY_PREVIOUS", previous);
            }
        }
    }
    if let Some(entitlements) = extra.entitlements {
        builder = builder
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(entitlements);
    }
    let app = builder
        .setting("AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR", per_hour)
        .setting("AUTOXIDE_NOTIFICATIONS_LINK_HOSTS", "shop.example")
        .user("admin", 1, ADMIN_PERMISSIONS)
        .user("alice", 2, &[])
        .user("bob", BOB, &[])
        .user("settings", 4, &["kernel.settings.manage"])
        .user("staff", 3, &["notifications.platform_notices.send"])
        .user("sender", 5, &["notifications.send"])
        .provide::<dyn Users>(users)
        .provide::<dyn TenantAdmins>(admins)
        .provide::<dyn Mailer>(mailer)
        .provide::<dyn SmsSender>(sender)
        .provide::<dyn WebPushSender>(browser)
        .provide::<dyn MobilePushSender>(mobile)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let notifier = app.api::<dyn Notifier>().unwrap();
    for kind in [SHIPPED, SIGN_IN, PUSHED] {
        notifier.declare(kind).unwrap();
    }
    Fixture { app, notifier, mails, flaky, web_push, push_broken, mobile_push }
}

async fn fixture(test: &TestDatabase) -> Fixture {
    fixture_with(test, "20").await
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/notifications{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

async fn run_jobs(app: &TestApp) {
    for _ in 0..3 {
        app.modules().worker(4).unwrap().blocked_delay(Duration::ZERO).run_once().await.unwrap();
    }
}

fn to_alice(kind: &NotificationKind, key: &str) -> Notification {
    Notification::new(
        kind.key(),
        Recipient::User(Uuid::from_u128(2)),
        json!({"code": "DH001", "percent": 30}),
        key,
    )
}

/// Trạng thái các tin (theo kênh) mang khoá chống trùng `key`.
async fn statuses(app: &TestApp, key: &str) -> HashMap<String, (String, String)> {
    let (status, page) = call(app, "GET", "/messages?limit=200", "admin", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["dedupe_key"] == key)
        .map(|row| {
            (
                row["channel"].as_str().unwrap().to_owned(),
                (
                    row["status"].as_str().unwrap().to_owned(),
                    row["skip_reason"].as_str().unwrap().to_owned(),
                ),
            )
        })
        .collect()
}

#[tokio::test]
async fn email_va_hop_thu_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let outcome =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 2, "{outcome:?}");
        // Gọi lại cùng khoá: cùng các tin, không thêm.
        let again =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        assert_eq!(again.message_ids, outcome.message_ids);
        run_jobs(&fx.app).await;
        run_jobs(&fx.app).await;

        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "alice@example.com");
        // Thư gắn tài khoản người nhận: module `mail` xuất và xoá nó theo tài khoản.
        assert_eq!(mails[0].to_user, Some(Uuid::from_u128(2)));
        assert_eq!(mails[0].subject, "Order DH001 shipped");
        // Link huỷ nhận một chạm chỉ khi site là `https` (`tests/unsubscribe.rs`); site ở đây là `http`.
        assert!(mails[0].headers.is_empty(), "{:?}", mails[0].headers);

        let (status, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox["data"][0]["title"], "Order DH001 shipped");
        assert!(inbox["pagination"].is_object());
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 1);
        let id = inbox["data"][0]["id"].as_str().unwrap().to_owned();
        // Người khác không đánh dấu được tin của alice.
        let (status, _) =
            call(&fx.app, "POST", &format!("/me/inbox/{id}/read"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, read) =
            call(&fx.app, "POST", &format!("/me/inbox/{id}/read"), "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert!(read["data"]["read_at"].is_string());
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 0);
        let (_, all) = call(&fx.app, "POST", "/me/inbox/read-all", "alice", None).await;
        assert_eq!(all["data"]["updated"], 0);

        let sent = statuses(&fx.app, "order-1").await;
        assert_eq!(sent["email"].0, "sent");
        assert_eq!(sent["in_app"].0, "sent");
        let (status, _) = call(&fx.app, "GET", "/messages", "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Loại chưa khai.
        let error = fx
            .notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new("shop.nope", Recipient::User(Uuid::from_u128(2)), json!({}), "x"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "notifications.kind_unknown");
        let (status, kinds) = call(&fx.app, "GET", "/kinds", "alice", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            kinds["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind["key"] == "shop.new_sign_in" && kind["locked"] == true)
        );
    })
    .await
    .unwrap();
}

/// Thư tới địa chỉ thô không gắn tài khoản nào: không có tài khoản để xuất hay xoá theo.
#[tokio::test]
async fn thu_toi_dia_chi_tho_khong_gan_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let raw = Notification::new(
            SHIPPED.key(),
            Recipient::Email("client@example.com".to_owned()),
            json!({"code": "DH002"}),
            "raw-1",
        );
        fx.notifier.notify(DEFAULT_TENANT, raw).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "client@example.com");
        assert_eq!(mails[0].to_user, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tuy_chon_tat_bo_qua_nhung_bao_mat_khong_tat_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let off = json!({"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]});
        let (status, prefs) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK, "{prefs}");
        assert_eq!(prefs["data"]["saved"], 1, "{prefs}");
        let (_, mine) = call(&fx.app, "GET", "/me/preferences?limit=200", "alice", None).await;
        let shipped = mine["data"].as_array().unwrap().iter().find(|kind| kind["kind"] == "shop.order_shipped").unwrap();
        assert_eq!(shipped["channels"][0]["enabled"], false);
        let locked = json!({"items": [{"target": "kind:shop.new_sign_in", "channel": "email", "enabled": false}]});
        let (status, problem) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(locked)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.preference_locked");
        let bad = json!({"items": [{"target": "kind:nope", "channel": "fax", "enabled": true}]});
        let (_, problem) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(bad)).await;
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");

        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-2")).await.unwrap();
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.skipped[0].channel, Channel::Email);
        assert_eq!(outcome.skipped[0].reason, SkipReason::PreferenceOff);
        // Tin bảo mật bỏ qua tuỳ chọn: vẫn gửi email.
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "signin-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].subject, "New sign-in");
        let (_, mine) = call(&fx.app, "GET", "/me/preferences", "alice", None).await;
        let security = mine["data"].as_array().unwrap().iter().find(|kind| kind["kind"] == "shop.new_sign_in").unwrap();
        assert_eq!(security["channels"][0]["locked"], true);
        assert_eq!(security["channels"][0]["enabled"], true);
    })
    .await
    .unwrap();
}

/// Tin bảo mật mang mã hay link bí mật: khách không thay được mẫu của nó.
#[tokio::test]
async fn mau_cua_tin_bao_mat_khong_luu_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let body = json!({"subject": "Hi", "body_text": "Hi"});
        let (status, problem) =
            call(&fx.app, "PUT", "/templates/shop.new_sign_in/email/en/draft", "admin", Some(body))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "notifications.template_locked", "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn day_bi_mat_thi_xoa_dang_ky() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let p256dh = "B".repeat(87);
        let endpoint = "https://push.example/send/abc";
        let bad = json!({"endpoint": "http://insecure.example", "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}});
        let (status, problem) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.push_subscription_invalid");
        // PT-10: máy chủ nội bộ (loopback, metadata của cloud, mạng riêng, localhost) bị từ chối khi lưu.
        for internal in ["https://127.0.0.1/send", "https://169.254.169.254/latest/meta-data",
            "https://[::1]:8443/x", "https://10.0.0.5/x", "https://localhost/x", "https://push.localhost/x"]
        {
            let bad = json!({"endpoint": internal, "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}});
            let (status, problem) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(bad)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{internal}: {problem}");
            assert_eq!(problem["code"], "notifications.push_subscription_invalid");
        }
        let good = json!({"endpoint": endpoint, "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}, "expirationTime": null});
        let (status, created) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(good.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let subscription = created["data"]["id"].as_str().unwrap().to_owned();
        // Đăng ký lại cùng trình duyệt: cùng dòng.
        let (_, again) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(good)).await;
        assert_eq!(again["data"]["id"], subscription.as_str());
        let device = json!({"platform": "android", "token": "device-token-1", "app_id": "com.example.shop"});
        let (status, created) = call(&fx.app, "POST", "/me/device-tokens", "alice", Some(device)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(!created.to_string().contains("device-token-1"));
        // Secret lưu đã mã hoá.
        let stored = all_tenants(fx.app.database())
            .read()
            .find::<crate::entity::PushSubscription>()
            .one()
            .await
            .unwrap()
            .unwrap()
            .auth_secret;
        assert!(stored.starts_with("sealed:"), "{stored}");

        fx.web_push.mark_gone(endpoint);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.web_push.count(), 0);
        assert_eq!(fx.mobile_push.count(), 1);
        let sent = statuses(&fx.app, "push-1").await;
        assert_eq!(sent["web_push"], ("skipped".to_owned(), "no_address".to_owned()));
        assert_eq!(sent["mobile_push"].0, "sent");
        // Dịch vụ đẩy báo mất: đăng ký đã bị xoá.
        let (status, _) = call(&fx.app, "DELETE", &format!("/me/push-subscriptions/{subscription}"), "alice", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Không còn đăng ký: lần sau web push không có địa chỉ ngay từ đầu.
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-2")).await.unwrap();
        assert!(outcome.skipped.iter().any(|skip| skip.channel == Channel::WebPush && skip.reason == SkipReason::NoAddress));
        let (status, key) = call(&fx.app, "GET", "/public/web-push-key", "", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(key["data"]["public_key"].is_string());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thong_bao_nen_tang_toi_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let notice =
            json!({"category": "transactional", "title": "Maintenance", "body": "Sunday 02:00."});
        let (status, _) =
            call(&fx.app, "POST", "/platform-notices", "alice", Some(notice.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(
            &fx.app,
            "POST",
            "/platform-notices",
            "staff",
            Some(json!({"category": "x", "title": "", "body": "b"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let (status, queued) =
            call(&fx.app, "POST", "/platform-notices", "staff", Some(notice)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        run_jobs(&fx.app).await;
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 1, "{inbox}");
        assert_eq!(inbox["data"][0]["title"], "Maintenance");
        let (_, alice) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(alice["data"].as_array().unwrap().is_empty());
        assert!(
            fx.mails
                .sent()
                .iter()
                .any(|mail| mail.to == "admin@example.com" && mail.subject == "Maintenance")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_moi_gio_khong_ap_cho_tin_bao_mat() {
    TestDatabase::run(async |test| {
        let fx = fixture_with(test, "1").await;
        assert_eq!(
            fx.notifier
                .notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-1"))
                .await
                .unwrap()
                .message_ids
                .len(),
            2
        );
        let limited = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-2")).await.unwrap();
        assert!(limited.message_ids.is_empty());
        assert!(limited.skipped.iter().all(|skip| skip.reason == SkipReason::Throttled));
        let security = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "t-3")).await.unwrap();
        assert_eq!(security.message_ids.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn permission_kiem_truoc_khi_tra() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let unknown = json!({"kind": "shop.nope", "recipient": {"user_id": Uuid::from_u128(2)}, "dedupe_key": "k"});
        let (status, _) = call(&fx.app, "POST", "/messages", "alice", Some(unknown.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(&fx.app, "POST", "/messages", "admin", Some(unknown)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.kind_unknown");
        let two = json!({"kind": "shop.order_shipped", "recipient": {"email": "a@example.com", "phone": "+84912345678"}, "dedupe_key": "k"});
        let (status, _) = call(&fx.app, "POST", "/messages", "admin", Some(two)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let missing = Uuid::now_v7();
        let (status, _) = call(&fx.app, "GET", &format!("/messages/{missing}"), "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(&fx.app, "GET", &format!("/messages/{missing}"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "notifications.message_not_found");

    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_dung_chung_service() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let client = fx.app.mcp("admin").await.unwrap();
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_notification",
                json!({"kind": "shop.order_shipped", "user_id": Uuid::from_u128(2), "params": {"code": "A1"}, "dedupe_key": "mcp-1"}),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        run_jobs(&fx.app).await;
        let alice = fx.app.mcp("alice").await.unwrap();
        let inbox = alice.call_tool(autoxide_testkit::tool("notifications.list_my_inbox", json!({}))).await.unwrap();
        assert!(format!("{inbox:?}").contains("Order A1 shipped"), "{inbox:?}");
        let read = alice.call_tool(autoxide_testkit::tool("notifications.mark_inbox_read", json!({}))).await.unwrap();
        assert!(format!("{read:?}").contains("updated"), "{read:?}");
        let denied = alice
            .call_tool(autoxide_testkit::tool("notifications.list_messages", json!({})))
            .await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

/// Việc của kernel thành tin trong ứng dụng: job người dùng yêu cầu đã xong → tin cho người
/// yêu cầu; ghi chú có nhắc @ → tin cho người được nhắc; event giao lại không tạo tin thứ hai.
/// Job gửi chỉ gửi tin còn `queued`: tin đã huỷ (`canceled`, vd tài khoản bị xoá hay nhóm quảng cáo bị bỏ) hay đã
/// gửi (`sent`) thì job chạy lại không gửi gì và không đổi trạng thái.
#[tokio::test]
async fn job_bo_qua_tin_khong_con_cho_gui() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "late-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "late-2")).await.unwrap();
        // Trước khi job chạy: tin email của `late-1` bị huỷ, của `late-2` đã gửi (vd bởi một lần chạy khác).
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        for (key, status) in [("late-1", "canceled"), ("late-2", "sent")] {
            transaction
                .update::<crate::entity::Message>()
                .set(crate::entity::Message::STATUS, status.to_owned())
                .filter(crate::entity::Message::DEDUPE_KEY.eq(key.to_owned()))
                .filter(crate::entity::Message::CHANNEL.eq("email".to_owned()))
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        assert_eq!(statuses(&fx.app, "late-1").await["email"].0, "canceled");
        assert_eq!(statuses(&fx.app, "late-2").await["email"].0, "sent");
        // Kênh trong ứng dụng của cùng thông báo vẫn đi bình thường.
        assert_eq!(statuses(&fx.app, "late-1").await["in_app"].0, "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_xong_thanh_tin_trong_ung_dung() {
    #[derive(serde::Serialize)]
    struct JobFinished {
        job_id: Uuid,
        kind: &'static str,
        label: &'static str,
        status: &'static str,
        requested_by: Uuid,
    }
    impl autoxide_kernel::event::Event for JobFinished {
        const NAME: &'static str = "kernel.job_finished";
    }
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let outbox = autoxide_kernel::event::Outbox::standalone("kernel", []);
        let alice = Uuid::from_u128(2);
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        let job = JobFinished {
            job_id: Uuid::now_v7(),
            kind: "kernel.export_list",
            label: "CSV export of content-entries",
            status: "succeeded",
            requested_by: alice,
        };
        outbox.record(&transaction, &tenant, actor, None, &job).await.unwrap();
        transaction.commit().await.unwrap();
        let dispatcher = fx.app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        run_jobs(&fx.app).await;

        let (status, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        let titles: Vec<&str> = inbox["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, ["CSV export of content-entries: succeeded"], "{inbox}");
        let (_, admin) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(admin["data"], json!([]), "tin chỉ tới đúng người");
        assert!(fx.mails.sent().is_empty(), "chỉ tin trong ứng dụng");
    })
    .await
    .unwrap();
}

const TEXTED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Sms],
    template("shop.texted", "Code", "Your code is {code}.", "Code {code}"),
);

/// Máy chủ không có bên gửi của kênh (không module nào công bố `SmsSender`): kênh tắt — tin được ghi `skipped`
/// với lý do `channel_disabled`, báo trong `skipped` của kết quả, không lỗi và không thử gửi.
#[tokio::test]
async fn kenh_khong_co_ben_gui_thi_tat() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, ADMIN_PERMISSIONS)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(TEXTED).unwrap();
        let notification = Notification::new(
            TEXTED.key(),
            Recipient::Phone("+84912345678".to_owned()),
            json!({"code": "123456"}),
            "texted-1",
        );
        let outcome = notifier.notify(DEFAULT_TENANT, notification).await.unwrap();
        assert!(outcome.message_ids.is_empty(), "{outcome:?}");
        assert_eq!(outcome.skipped.len(), 1, "{outcome:?}");
        assert_eq!(outcome.skipped[0].channel, Channel::Sms);
        assert_eq!(outcome.skipped[0].reason, SkipReason::ChannelDisabled);
        run_jobs(&app).await;
        let sent = statuses(&app, "texted-1").await;
        assert_eq!(sent["sms"], ("skipped".to_owned(), "channel_disabled".to_owned()));
    })
    .await
    .unwrap();
}
