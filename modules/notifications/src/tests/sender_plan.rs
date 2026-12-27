//! Bên gửi SMS và đẩy là module cắm ngoài: khách mà gói không gồm module đó thì không gửi qua nó (cả hai database), dù nó đăng ký
//! trước hay sau `notifications`, và cả khi gói đổi sau lúc xếp hàng.

use super::*;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;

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

/// Các kênh có tin ở trạng thái `status`, và lý do bỏ qua (rỗng: không có).
async fn channels(tenant: &TenantContext, status: &str) -> Vec<(String, String)> {
    let read = tenant.db().read_latest();
    let rows = read.find::<crate::entity::Message>().all().await.unwrap();
    let mut found: Vec<_> = rows
        .into_iter()
        .filter(|row| row.status == status)
        .map(|row| (row.channel, row.skip_reason))
        .collect();
    found.sort();
    found.dedup();
    found
}

#[tokio::test]
async fn khach_ngoai_goi_khong_gui_qua_ben_gui_cam_ngoai() {
    for before in [true, false] {
        TestDatabase::run(async |test| {
            let alice = user(2, "alice@example.com");
            let people = Arc::new(People(HashMap::from([(Uuid::from_u128(2), alice)])));
            let plans = FakePlans::default();
            let senders = Senders::default();
            let builder = TestApp::builder(test)
                .setting("AUTOXIDE_HTTP_PUBLIC_URL", "http://app.example.test")
                .plans(&plans)
                .tenant("with")
                .tenant("without")
                .user_in("with", "a", 2, ADMIN_PERMISSIONS)
                .user_in("without", "b", 2, ADMIN_PERMISSIONS)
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
            let with = registered(&app, "with", "a").await;
            let without = registered(&app, "without", "b").await;
            plans.set_modules(without.id(), &[]);

            ping(&notifier, &without, "1").await;
            run_jobs(&app).await;
            assert_eq!(senders.sent(), [0, 0, 0]);
            assert!(channels(&without, "sent").await.is_empty());
            let skipped = channels(&without, "skipped").await;
            for channel in ["sms", "web_push", "mobile_push"] {
                let off = (channel.to_owned(), "channel_disabled".to_owned());
                assert!(skipped.contains(&off), "{channel}: {skipped:?}");
            }

            ping(&notifier, &with, "1").await;
            run_jobs(&app).await;
            assert_eq!(senders.sent(), [1, 1, 1]);

            // Gói bỏ module sau khi đã xếp hàng, trước khi gửi.
            ping(&notifier, &with, "2").await;
            plans.set_modules(with.id(), &[]);
            run_jobs(&app).await;
            assert_eq!(senders.sent(), [1, 1, 1]);
        })
        .await
        .unwrap();
    }
}
