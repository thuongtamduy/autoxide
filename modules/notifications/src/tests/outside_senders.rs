//! Bên gửi SMS và đẩy là module cắm ngoài: thông báo đi qua nó dù nó đăng ký trước hay sau `notifications`. Cả hai
//! database.

use super::*;
use autoxide_kernel::module::{Manifest, Module, StartContext};

#[derive(Clone, Default)]
struct Senders {
    sms: Arc<FakeSmsSender>,
    web: Arc<FakeWebPushSender>,
    mobile: Arc<FakeMobilePushSender>,
}

impl Module for Senders {
    fn manifest(&self) -> Manifest {
        Manifest::new("senders", "Test module: outside senders.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn SmsSender>(self.sms.clone())?;
        context.provide::<dyn WebPushSender>(self.web.clone())?;
        context.provide::<dyn MobilePushSender>(self.mobile.clone())
    }
}

impl Senders {
    /// Số lần đã gửi: SMS, web push, đẩy di động.
    fn sent(&self) -> [usize; 3] {
        [
            self.sms.sent.lock().unwrap().len(),
            self.web.sent.lock().unwrap().len(),
            self.mobile.count(),
        ]
    }
}

const TEXTED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Sms, Channel::WebPush, Channel::MobilePush],
    template("shop.texted", "Ping", "Ping body", "Ping"),
);

/// Khách `slug` của app, một người dùng đã đăng ký trình duyệt và thiết bị (`token`: của người đó ở khách này).
async fn registered(app: &TestApp, slug: &str, token: &str) -> TenantContext {
    let push = json!({"endpoint": format!("https://fcm.googleapis.com/{token}"),
                      "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
    let device = json!({"platform": "ios", "token": format!("t-{token}"), "app_id": "x"});
    for (uri, body) in [("push-subscriptions", push), ("device-tokens", device)] {
        let request = app.request(Method::POST, &format!("/api/v1/notifications/me/{uri}"));
        let request = request.token(token).header("autoxide-tenant", slug).json(body);
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    }
    app.tenant(slug).await.unwrap()
}

/// Một thông báo tới người dùng (đẩy) và một tới số điện thoại (SMS).
async fn ping(notifier: &Arc<dyn Notifier>, tenant: &TenantContext, key: &str) {
    let phone = Recipient::Phone("+84912345678".into());
    for (to, key) in [
        (Recipient::User(Uuid::from_u128(2)), format!("user-{key}")),
        (phone, format!("phone-{key}")),
    ] {
        let notification = Notification::new(TEXTED.key(), to, json!({}), key);
        notifier.notify(tenant.id(), notification).await.unwrap();
    }
}

#[tokio::test]
async fn ben_gui_dang_ky_truoc_hay_sau_deu_gui() {
    for before in [true, false] {
        TestDatabase::run(async |test| {
            let alice = user(2, "alice@example.com");
            let people = Arc::new(People(HashMap::from([(Uuid::from_u128(2), alice)])));
            let senders = Senders::default();
            let builder = TestApp::builder(test)
                .setting("AUTOXIDE_HTTP_PUBLIC_URL", "http://app.example.test")
                .tenant("acme")
                .user_in("acme", "a", 2, ADMIN_PERMISSIONS)
                .provide::<dyn Users>(people.clone())
                .provide::<dyn TenantAdmins>(people)
                .provide::<dyn Mailer>(Arc::new(FakeMailer::new()));
            let builder = if before {
                builder.module(senders.clone()).module(crate::module())
            } else {
                builder.module(crate::module()).module(senders.clone())
            };
            let app = builder.build().await.unwrap();
            let notifier = app.api::<dyn Notifier>().unwrap();
            notifier.declare(TEXTED).unwrap();
            let acme = registered(&app, "acme", "a").await;
            ping(&notifier, &acme, "1").await;
            run_jobs(&app).await;
            assert_eq!(senders.sent(), [1, 1, 1]);
        })
        .await
        .unwrap();
    }
}
