//! Hạn mức gửi mã SMS khi có lỗi và khi đồng thời: lỗi giữa lúc đếm và lúc gửi (chưa SMS nào đi) hoàn mọi lượt đã đếm;
//! bộ đếm của một bậc hỏng thì hoàn các bậc đã đếm; nhiều yêu cầu đồng thời dừng đúng ở trần của khách. Chạy trên SQLite
//! và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::{FakeSmsSender, TestDatabase};
use uuid::Uuid;

use crate::phone::PhoneService;
use crate::testing::Services;
use crate::user::NewUser;

const NUMBER: &str = "+84912345678";

fn phones(services: &Services, sms: &Arc<FakeSmsSender>) -> PhoneService {
    let sms: Arc<dyn SmsSender> = sms.clone();
    crate::testing::phone_service(services, Some(sms), None)
}

async fn person(services: &Services, email: &str) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: "Ada".to_owned(),
        password: Some("correct horse battery staple".to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Tài khoản bị xoá sau lần đọc kiểm (bản đọc trễ) nhưng trước transaction ghi: lỗi sau khi đã đếm, chưa SMS nào đi —
/// mọi lượt (số, khách) được hoàn, người khác vẫn gửi đủ tới số đó.
#[tokio::test]
async fn loi_truoc_khi_gui_hoan_moi_luot() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, &sms);
        phones.tenant_per_hour = crate::phone::SENDS_PER_NUMBER_PER_HOUR;
        let gone = person(&services, "gone@example.com").await;
        let bob = person(&services, "bob@example.com").await;
        test.freeze_reads(&services.database).await.unwrap();
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        write.sql("DELETE FROM auth_user WHERE id = :id").bind("id", gone).execute().await.unwrap();
        write.commit().await.unwrap();

        for _ in 0..=crate::phone::SENDS_PER_NUMBER_PER_HOUR {
            let refused = phones.start(tenant, gone, NUMBER, Language::En).await.unwrap_err();
            assert_eq!(refused.kind(), autoxide_kernel::error::ErrorKind::NotFound, "{refused}");
        }
        assert!(sms.sent.lock().unwrap().is_empty());
        // Trần của số và của khách còn nguyên.
        for _ in 0..crate::phone::SENDS_PER_NUMBER_PER_HOUR {
            phones.start(tenant, bob, NUMBER, Language::En).await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Bộ đếm bậc toàn máy chủ hỏng (database của khách nền tảng không có bảng đếm): không SMS nào đi, các bậc đã đếm của
/// khách (tài khoản, số, khách) được hoàn.
#[tokio::test]
async fn bo_dem_loi_hoan_cac_bac_da_dem() {
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let url = test.extra_database().await.unwrap();
        let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let empty = autoxide_kernel::database::Database::connect(&config.database).await.unwrap();
        let mut broken = phones(&services, &sms);
        broken.tenants = autoxide_testkit::tenant_directory(&empty, &crate::testing::manifest());
        broken.tenant_per_hour = 1;
        let ada = person(&services, "ada@example.com").await;

        for _ in 0..=crate::phone::SENDS_PER_HOUR {
            let refused = broken.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
            assert_ne!(refused.code(), "auth.phone_code_throttled", "{refused}");
        }
        assert!(sms.sent.lock().unwrap().is_empty());
        let mut working = phones(&services, &sms);
        working.tenant_per_hour = 1;
        working.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        assert_eq!(sms.sent.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Nhiều tài khoản xin mã đồng thời tới nhiều số khác nhau: đúng `tenant_per_hour` SMS đi, phần còn lại
/// `auth.phone_code_throttled`.
#[tokio::test]
async fn tran_cua_khach_dung_khi_dong_thoi() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, &sms);
        phones.tenant_per_hour = 3;
        let mut users = Vec::new();
        for round in 0..8 {
            users.push(person(&services, &format!("user{round}@example.com")).await);
        }
        // Mỗi yêu cầu một task: các lần đếm và ghi xen kẽ nhau trên database.
        let phones = Arc::new(phones);
        let mut tasks = tokio::task::JoinSet::new();
        for (round, user) in users.into_iter().enumerate() {
            let (phones, tenant) = (phones.clone(), tenant.clone());
            let number = format!("+8498765432{round}");
            tasks.spawn(async move { phones.start(&tenant, user, &number, Language::En).await });
        }
        let results = tasks.join_all().await;
        let sent = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(sent, 3, "{results:?}");
        for result in results.iter().filter_map(|result| result.as_ref().err()) {
            assert_eq!(result.code(), "auth.phone_code_throttled", "{result}");
        }
        assert_eq!(sms.sent.lock().unwrap().len(), 3);
    })
    .await
    .unwrap();
}
