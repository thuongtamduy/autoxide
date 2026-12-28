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
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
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

mod account_sms;
mod basics;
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
mod plan_read_only;
mod privacy_outcome;
mod private_mail;
mod purge;
mod request_links;
mod responsible;
mod schedule;
mod sender_plan;
mod support_requests;
mod templates;
mod tools;
mod unsubscribe;
mod unverified;
mod waiting;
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
        mail: autoxide_kernel::mail::Mail,
    ) -> Result<(), Error> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::internal("mail server down"));
        }
        self.inner.send(tenant, mail).await
    }

    async fn send_in(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        mail: autoxide_kernel::mail::Mail,
    ) -> Result<(), Error> {
        self.send(tenant, mail).await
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
    /// `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS`; `None`: mặc định.
    pub push_hosts: Option<&'static str>,
    /// Bên tra người giữ quyền (gửi theo nhóm); `None`: máy chủ không có.
    pub holders: Option<Arc<dyn autoxide_kernel::unstable::access::PermissionHolders>>,
    /// Người gọi token `viewer`, dựng tay (người vào bằng quyền chỉ đọc).
    pub viewer: Option<autoxide_kernel::access::Principal>,
}

impl Default for Extra {
    fn default() -> Self {
        Extra {
            secret_key: "a-configured-secret-that-is-long-enough-0123",
            previous_key: None,
            entitlements: None,
            push_hosts: None,
            holders: None,
            viewer: None,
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
        builder = builder.tenant("other").user_in("other", "carol", 0xca401, &[]);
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
    if let Some(hosts) = extra.push_hosts {
        builder = builder.setting("AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS", hosts);
    }
    if let Some(holders) = extra.holders {
        builder =
            builder.provide::<dyn autoxide_kernel::unstable::access::PermissionHolders>(holders);
    }
    if let Some(entitlements) = extra.entitlements {
        builder = builder
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(entitlements);
    }
    if let Some(viewer) = extra.viewer {
        builder = builder.principal("viewer", viewer);
    }
    let app = builder
        .setting("AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR", per_hour)
        .setting("AUTOXIDE_NOTIFICATIONS_LINK_HOSTS", "shop.example")
        .user("admin", 1, ADMIN_PERMISSIONS)
        .user("alice", 2, &[])
        .user("bob", BOB, &[])
        .user("settings", 4, &["kernel.settings.manage"])
        .user("staff", 3, &["notifications.platform_notices.send"])
        .user("platform", 9, &["kernel.tenants.manage", "kernel.tenants.read"])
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
