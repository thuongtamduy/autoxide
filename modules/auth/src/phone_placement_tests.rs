//! Trần chung theo số (`AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`) khi các khách nằm ở database KHÁC nhau (placement
//! `dedicated` riêng cho mỗi khách): bộ đếm ở khách nền tảng (database chính), nên mọi khách dùng chung một bộ đếm,
//! không phải mỗi database một bộ. Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use uuid::Uuid;

use crate::phone::PhoneService;
use crate::user::{NewUser, UserService};

const PASSWORD: &str = "correct horse battery staple";
const NUMBER: &str = "+84912345678";

#[tokio::test]
async fn tran_chung_dem_chung_khi_khach_o_database_khac_nhau() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let app = TestApp::builder(test)
            .tenant_dedicated("b")
            .tenant_dedicated("c")
            .provide::<dyn SmsSender>(sms.clone())
            .provide::<dyn autoxide_kernel::unstable::mail::Mailer>(Arc::new(
                autoxide_testkit::FakeMailer::default(),
            ))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (b, c) = (app.tenant("b").await.unwrap(), app.tenant("c").await.unwrap());
        // Hai khách thật ở hai database riêng, khác database chính (nơi khách nền tảng đếm).
        let main = autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT;
        assert_ne!(b.placement(), c.placement());
        assert!(b.placement() != main && c.placement() != main);

        let outbox = Outbox::standalone("auth", crate::events::all());
        let users = Arc::new(UserService::new(crate::password::Passwords::new(), outbox.clone()));
        let sender: Arc<dyn SmsSender> = sms.clone();
        let phones = PhoneService {
            users: users.clone(),
            sms: autoxide_kernel::module::Later::ready(Some(sender)),
            secrets: autoxide_kernel::secret::SecretKey::new(app.database().clone(), None),
            outbox,
            translations: autoxide_kernel::i18n::Translations::new(vec![(
                "auth",
                vec![("vi", include_str!("../locales/vi.json"))],
            )])
            .unwrap(),
            country: None,
            // Sổ khách của app (chế độ nhiều khách): khách nền tảng ở database chính.
            tenants: app.tenant_directory(&crate::testing::manifest()),
            server_per_number: 2,
            tenant_per_hour: 200,
        };
        let person = async |tenant: &TenantContext, email: &str| -> Uuid {
            let input = NewUser {
                email: email.to_owned(),
                name: "Someone".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            users.create(tenant, Actor::system(), input).await.unwrap().id
        };
        let ada = person(&b, "ada@b.example").await;
        let bob = person(&c, "bob@c.example").await;

        phones.start(&b, ada, NUMBER, Language::En).await.unwrap();
        phones.start(&c, bob, NUMBER, Language::En).await.unwrap();
        // Mỗi khách mới gửi 1 (hạn mức khách là 5); bộ đếm riêng theo database thì cả hai còn gửi được. Trần chung (2)
        // đếm cả hai database: khách nào gửi tiếp cũng bị từ chối.
        let refused = phones.start(&b, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        let refused = phones.start(&c, bob, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert_eq!(sms.sent.lock().unwrap().len(), 2, "chỉ hai mã rời máy chủ");
        // Số khác không bị ảnh hưởng.
        phones.start(&c, bob, "+84987654321", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}
