//! Hạn mức gửi mã số điện thoại khi có lỗi và khi nhiều request cùng lúc, cả SQLite và Postgres:
//! - lỗi giữa lúc đếm lượt và lúc gửi SMS (database hỏng khi lưu số chờ, tài khoản vừa bị xoá): chưa tin nào đi, mọi
//!   bậc được hoàn, số chờ không còn;
//! - bộ đếm của một bậc lỗi (không ghi được dòng đếm của khách nền tảng): các bậc đã đếm trước đó được hoàn;
//! - nhiều request song song tới các số / tài khoản khác nhau: đúng trần của khách, không hơn.

use std::sync::Arc;

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use uuid::Uuid;

use crate::phone::PhoneService;
use crate::testing::Services;
use crate::user::{NewUser, UserService};

const PASSWORD: &str = "correct horse battery staple";
const NUMBER: &str = "+84912345678";

async fn person(users: &UserService, tenant: &TenantContext, email: &str) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: "Someone".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    users.create(tenant, Actor::system(), input).await.unwrap().id
}

fn phones(services: &Services, sms: &Arc<FakeSmsSender>) -> PhoneService {
    let sender: Arc<dyn SmsSender> = sms.clone();
    crate::testing::phone_service(services, Some(sender), None)
}

/// Chạy `statements` (DDL) trên `database`, trong một transaction ghi.
async fn run_sql(database: &autoxide_kernel::database::Database, statements: &[&str]) {
    let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    for statement in statements {
        write.sql(statement).execute().await.unwrap();
    }
    write.commit().await.unwrap();
}

/// Mọi lần ghi số chờ vào `auth_user_phone` hỏng (như database lỗi giữa chừng), đọc vẫn được. Mỗi database một cách:
/// Postgres dùng trigger; SQLite thay bảng bằng view cùng tên (SQLite không ghi được vào view; thân trigger SQLite cần
/// `;` mà SQL viết tay chỉ chạy một câu mỗi lần).
async fn break_phone_writes(test: &TestDatabase, database: &autoxide_kernel::database::Database) {
    let statements: &[&str] = match test.backend() {
        DatabaseBackend::Sqlite => &[
            "ALTER TABLE auth_user_phone RENAME TO auth_user_phone_off",
            "CREATE VIEW auth_user_phone AS SELECT * FROM auth_user_phone_off",
        ],
        DatabaseBackend::Postgres => &[
            "CREATE FUNCTION auth_test_fault() RETURNS trigger LANGUAGE plpgsql \
             AS 'BEGIN RAISE EXCEPTION ''injected fault''; END'",
            "CREATE TRIGGER auth_test_fault BEFORE INSERT ON auth_user_phone \
             FOR EACH ROW EXECUTE FUNCTION auth_test_fault()",
        ],
    };
    run_sql(database, statements).await;
}

async fn heal_phone_writes(test: &TestDatabase, database: &autoxide_kernel::database::Database) {
    let statements: &[&str] = match test.backend() {
        DatabaseBackend::Sqlite => &[
            "DROP VIEW auth_user_phone",
            "ALTER TABLE auth_user_phone_off RENAME TO auth_user_phone",
        ],
        DatabaseBackend::Postgres => {
            &["DROP TRIGGER auth_test_fault ON auth_user_phone", "DROP FUNCTION auth_test_fault()"]
        }
    };
    run_sql(database, statements).await;
}

#[tokio::test]
async fn loi_giua_luc_dem_va_luc_gui_hoan_moi_bac() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, &sms);
        // Trần chặt ở mọi bậc: chỉ một lượt không được hoàn là lần gửi thật cuối bị từ chối.
        phones.tenant_per_hour = 2;
        phones.server_per_number = 2;
        let ada = person(&services.users, tenant, "ada@example.com").await;

        break_phone_writes(test, &services.database).await;
        // Nhiều hơn mọi trần: lượt nào không hoàn thì lần sau đã là `auth.phone_code_throttled`.
        for round in 0..=crate::phone::SENDS_PER_HOUR {
            let refused = phones.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
            // Lỗi database (không phải hạn mức); vòng lặp vượt mọi trần và phần gửi lại bên dưới mới chứng minh lượt đã
            // đếm được hoàn.
            assert_eq!(refused.kind(), ErrorKind::Internal, "lần {round}: {refused:?}");
        }
        assert!(sms.sent.lock().unwrap().is_empty());
        heal_phone_writes(test, &services.database).await;

        // Đủ trần của khách và trần chung của số, cho cùng tài khoản và cùng số.
        for round in 0..2 {
            let sent = phones.start(tenant, ada, NUMBER, Language::En).await;
            assert!(sent.is_ok(), "lần {round}: {sent:?}");
        }
        let refused = phones.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert_eq!(sms.sent.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá sau lần đọc kiểm (bản đọc trễ, `freeze_reads`) nhưng trước transaction ghi: lần kiểm trong
/// transaction trả 404 sau khi đã đếm, chưa SMS nào đi — mọi bậc (tài khoản, số, khách, số toàn máy chủ) được hoàn,
/// người khác vẫn gửi đủ tới số đó.
#[tokio::test]
async fn tai_khoan_vua_xoa_hoan_moi_bac() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, &sms);
        phones.tenant_per_hour = 2;
        phones.server_per_number = 2;
        let gone = person(&services.users, tenant, "gone@example.com").await;
        let bob = person(&services.users, tenant, "bob@example.com").await;
        test.freeze_reads(&services.database).await.unwrap();
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        write.sql("DELETE FROM auth_user WHERE id = :id").bind("id", gone).execute().await.unwrap();
        write.commit().await.unwrap();

        for round in 0..=crate::phone::SENDS_PER_HOUR {
            let refused = phones.start(tenant, gone, NUMBER, Language::En).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::NotFound, "lần {round}: {refused:?}");
        }
        assert!(sms.sent.lock().unwrap().is_empty());
        // Trần của khách và trần chung của số còn nguyên cho người khác, cùng số.
        for round in 0..2 {
            let sent = phones.start(tenant, bob, NUMBER, Language::En).await;
            assert!(sent.is_ok(), "lần {round}: {sent:?}");
        }
        let refused = phones.start(tenant, bob, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert_eq!(sms.sent.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Bậc toàn máy chủ đếm ở khách nền tảng, các bậc trước đếm ở khách `b`. Không ghi được dòng đếm mới của khách nền tảng:
/// bậc cuối lỗi sau khi các bậc của `b` đã đếm — các bậc đó phải được hoàn.
#[tokio::test]
async fn bo_dem_loi_thi_hoan_cac_bac_da_dem() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let app = TestApp::builder(test)
            .tenant("b")
            .provide::<dyn SmsSender>(sms.clone())
            .provide::<dyn autoxide_kernel::mail::Mailer>(Arc::new(
                autoxide_testkit::FakeMailer::default(),
            ))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let b = app.tenant("b").await.unwrap();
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
            tenants: app.tenant_directory(&crate::testing::manifest()),
            server_per_number: 10,
            // Một lượt không được hoàn ở bậc khách là lần gửi thật bị từ chối.
            tenant_per_hour: 2,
        };
        let ada = person(&users, &b, "ada@b.example").await;

        // Một lần gửi tới số khác để khách nền tảng có một dòng đếm; index tạm cho nó đúng một dòng, nên dòng của `NUMBER`
        // không ghi được (chạy trên cả hai database).
        phones.start(&b, ada, "+84987654321", Language::En).await.unwrap();
        let platform = app.default_tenant().id().as_uuid();
        let platform = match test.backend() {
            DatabaseBackend::Sqlite => format!("x'{}'", platform.simple()),
            DatabaseBackend::Postgres => format!("'{platform}'"),
        };
        let one_row = format!(
            "CREATE UNIQUE INDEX auth_test_fault ON auth_throttle (tenant_id) WHERE tenant_id = {platform}"
        );
        run_sql(app.database(), &[one_row.as_str()]).await;
        for round in 0..=crate::phone::SENDS_PER_HOUR {
            let refused = phones.start(&b, ada, NUMBER, Language::En).await.unwrap_err();
            // Lỗi database (không phải hạn mức); vòng lặp vượt trần khách và phần gửi lại bên dưới mới chứng minh các bậc đã
            // đếm được hoàn.
            assert_eq!(refused.kind(), ErrorKind::Internal, "lần {round}: {refused:?}");
        }
        run_sql(app.database(), &["DROP INDEX auth_test_fault"]).await;
        assert_eq!(sms.sent.lock().unwrap().len(), 1);

        phones.start(&b, ada, NUMBER, Language::En).await.unwrap();
        let refused = phones.start(&b, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_dong_thoi_dung_tran_cua_khach() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, &sms);
        let limit = 3;
        phones.tenant_per_hour = limit;
        let phones = Arc::new(phones);
        let mut people = Vec::new();
        for index in 0..8 {
            people.push(
                person(&services.users, &services.tenant, &format!("u{index}@example.com")).await,
            );
        }
        let tasks: Vec<_> = people
            .into_iter()
            .enumerate()
            .map(|(index, user)| {
                let (phones, tenant) = (phones.clone(), services.tenant.clone());
                tokio::spawn(async move {
                    let number = format!("+8498765430{index}");
                    phones.start(&tenant, user, &number, Language::En).await
                })
            })
            .collect();
        let mut sent = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => sent += 1,
                Err(error) => assert_eq!(error.code(), "auth.phone_code_throttled", "{error:?}"),
            }
        }
        assert_eq!(sent, limit);
        assert_eq!(sms.sent.lock().unwrap().len(), limit as usize);
    })
    .await
    .unwrap();
}

/// Tài khoản đã hết hạn mức của chính nó không được chạm bộ đếm chung toàn máy chủ của một số
/// bất kỳ. Đếm bậc chung trước thì nhiều request song song của một tài khoản đủ khoá số đó với mọi khách.
#[tokio::test]
async fn tai_khoan_het_han_muc_khong_cham_tran_chung() {
    use autoxide_kernel::tenancy::TenantId;
    use autoxide_kernel::unstable::tenancy::TenantStatus;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let b = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "b",
            "b",
            TenantStatus::Active,
            services.database.clone(),
        );
        let ada = person(&services.users, &b, "ada@b.example").await;
        for round in 0..crate::phone::SENDS_PER_HOUR {
            phones.start(&b, ada, &format!("+8498765432{round}"), Language::En).await.unwrap();
        }
        let before = crate::testing::count_rows(&services.database, "auth_throttle").await;
        let refused = phones.start(&b, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        let after = crate::testing::count_rows(&services.database, "auth_throttle").await;
        assert_eq!(after, before, "the counter shared by every tenant was touched");
    })
    .await
    .unwrap();
}
