//! Hợp đồng ổn định `AccountVerification` của kernel do `auth` cài: chưa / đã xác thực, chủ tự chứng minh hay quản trị
//! viên đặt hộ, số di động Việt Nam hay số khác, gỡ số, khoá / xoá tài khoản, cách ly khách, đọc bản vừa commit. Chạy
//! trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::{AccountVerification, PhoneVerification};
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use uuid::Uuid;

use crate::phone::PhoneService;
use crate::testing::Services;
use crate::user::NewUser;

/// Không nêu đã thấy bản nào.
const MISSING: autoxide_kernel::unstable::version::Precondition =
    autoxide_kernel::unstable::version::Precondition::Missing;

const MOBILE: &str = "+84912345678";
const FOREIGN: &str = "+14155550123";
const LANDLINE: &str = "+842438251234";

const OWNER_MOBILE: Option<PhoneVerification> = Some(PhoneVerification::by_owner(true));

async fn person(services: &Services, tenant: &TenantContext, email: &str) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: "Ada".to_owned(),
        password: Some("correct horse battery staple".to_owned()),
    };
    services.users.create(tenant, Actor::system(), input).await.unwrap().id
}

fn phones(services: &Services, sms: &Arc<FakeSmsSender>) -> PhoneService {
    crate::testing::phone_service(services, Some(sms.clone()), None)
}

/// Chủ tài khoản xin mã cho `number` rồi gõ đúng mã.
async fn prove(
    phones: &PhoneService,
    sms: &FakeSmsSender,
    tenant: &TenantContext,
    user: Uuid,
    number: &str,
) {
    phones.start(tenant, user, number, Language::En).await.unwrap();
    let code: String = sms.last_text(number).unwrap().chars().take(6).collect();
    phones.confirm(tenant, Actor::user(user), user, &code).await.unwrap();
}

/// Câu trả lời như module khác nhận: qua trait của kernel, không qua `PhoneService`.
async fn ask(
    phones: &dyn AccountVerification,
    tenant: &TenantContext,
    user: Uuid,
) -> Option<PhoneVerification> {
    phones.phone(tenant, user).await.unwrap()
}

#[tokio::test]
async fn chu_tu_xac_thuc_khac_quan_tri_dat_ho_va_so_nuoc_ngoai() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let ada = person(&services, tenant, "ada@example.com").await;

        // Chưa có số, tài khoản không có, số còn chờ mã: chưa xác thực.
        assert_eq!(ask(&phones, tenant, ada).await, None);
        assert_eq!(ask(&phones, tenant, Uuid::now_v7()).await, None);
        phones.start(tenant, ada, MOBILE, Language::En).await.unwrap();
        assert_eq!(ask(&phones, tenant, ada).await, None);

        prove(&phones, &sms, tenant, ada, MOBILE).await;
        let proved = ask(&phones, tenant, ada).await;
        assert_eq!(proved, OWNER_MOBILE);
        assert!(proved.unwrap().owner_proved_vietnam_mobile());

        // Đang chờ đổi sang số nước ngoài: câu trả lời vẫn theo số đã xác thực; xác nhận xong mới đổi.
        phones.start(tenant, ada, FOREIGN, Language::En).await.unwrap();
        assert_eq!(ask(&phones, tenant, ada).await, OWNER_MOBILE);
        prove(&phones, &sms, tenant, ada, FOREIGN).await;
        let foreign = ask(&phones, tenant, ada).await;
        assert_eq!(foreign, Some(PhoneVerification::by_owner(false)));
        assert!(!foreign.unwrap().owner_proved_vietnam_mobile());

        // Quản trị viên đặt hộ: không phải chủ chứng minh, dù là số di động Việt Nam.
        phones.set_verified(tenant, Actor::system(), ada, MOBILE, MISSING).await.unwrap();
        let set = ask(&phones, tenant, ada).await;
        assert_eq!(set, Some(PhoneVerification::by_administrator(true)));
        assert!(!set.unwrap().owner_proved_vietnam_mobile());
        phones.set_verified(tenant, Actor::system(), ada, LANDLINE, MISSING).await.unwrap();
        assert_eq!(
            ask(&phones, tenant, ada).await,
            Some(PhoneVerification::by_administrator(false))
        );

        // Gỡ số: chưa xác thực.
        prove(&phones, &sms, tenant, ada, MOBILE).await;
        assert_eq!(ask(&phones, tenant, ada).await, OWNER_MOBILE);
        phones.remove(tenant, Actor::user(ada), ada, "user", MISSING).await.unwrap();
        assert_eq!(ask(&phones, tenant, ada).await, None);
    })
    .await
    .unwrap();
}

/// Số quản trị viên đặt hộ: chủ tài khoản tự chứng minh chính số đó được (không phải gỡ trước). Quản trị viên lưu lại
/// đúng số chủ đã chứng minh thì bằng chứng còn nguyên, kể cả giờ xác thực.
#[tokio::test]
async fn chu_xac_thuc_lai_so_dat_ho_va_dat_lai_khong_mat_bang_chung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let ada = person(&services, tenant, "ada@example.com").await;

        phones.set_verified(tenant, Actor::system(), ada, MOBILE, MISSING).await.unwrap();
        prove(&phones, &sms, tenant, ada, MOBILE).await;
        assert_eq!(ask(&phones, tenant, ada).await, OWNER_MOBILE);
        // Chủ đã chứng minh rồi thì không gửi mã cho cùng số nữa.
        let again = phones.start(tenant, ada, MOBILE, Language::En).await.unwrap_err();
        assert_eq!(again.code(), "auth.phone_already_verified");

        let before = phones.status(tenant, ada).await.unwrap();
        let kept =
            phones.set_verified(tenant, Actor::system(), ada, MOBILE, MISSING).await.unwrap();
        // Vẫn là một lần ghi: chỉ phiên bản đổi.
        assert_ne!(kept.version, before.version);
        assert_eq!(crate::phone::PhoneStatus { version: before.version, ..kept.clone() }, before);
        assert_eq!(phones.status(tenant, ada).await.unwrap(), kept);
        assert_eq!(ask(&phones, tenant, ada).await, OWNER_MOBILE);

        // Event nói cả hai lần đổi: đặt hộ, rồi chủ tự chứng minh; lần lưu lại cuối không ghi gì.
        let events = crate::testing::recorded_events(&services.database).await;
        let by_administrator: Vec<bool> = events
            .iter()
            .filter(|event| event.0 == "auth.phone_verified")
            .map(|event| event.3.contains("\"by_administrator\":true"))
            .collect();
        assert_eq!(by_administrator, [true, false]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_hay_xoa_tai_khoan_thi_het_xac_thuc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let ada = person(&services, tenant, "ada@example.com").await;
        prove(&phones, &sms, tenant, ada, MOBILE).await;
        let write = tenant.db().begin_write().await.unwrap();
        services.users.lock_out_in(tenant, &write, Actor::system(), ada, false).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(ask(&phones, tenant, ada).await, None);

        let bob = person(&services, tenant, "bob@example.com").await;
        prove(&phones, &sms, tenant, bob, MOBILE).await;
        services.users.delete(tenant, Actor::system(), bob).await.unwrap();
        assert_eq!(ask(&phones, tenant, bob).await, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_thay_xac_thuc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let a = &services.tenant;
        let b = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let in_a = person(&services, a, "ada@example.com").await;
        let in_b = person(&services, &b, "ada@example.com").await;
        prove(&phones, &sms, a, in_a, MOBILE).await;

        assert_eq!(ask(&phones, a, in_a).await, OWNER_MOBILE);
        // Người của A hỏi ở khách B (làm việc ở B nhờ uỷ quyền), và tài khoản cùng email ở B: chưa xác thực.
        assert_eq!(ask(&phones, &b, in_a).await, None);
        assert_eq!(ask(&phones, &b, in_b).await, None);
        assert_eq!(ask(&phones, a, in_b).await, None);
    })
    .await
    .unwrap();
}

/// Bản sao đọc bị trễ: số vừa gỡ thì câu trả lời là "chưa" ngay, và số vừa xác thực thì "rồi" ngay.
#[tokio::test]
async fn doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, &sms);
        let ada = person(&services, tenant, "ada@example.com").await;
        let bob = person(&services, tenant, "bob@example.com").await;
        prove(&phones, &sms, tenant, ada, MOBILE).await;

        test.freeze_reads(&services.database).await.unwrap();
        phones.remove(tenant, Actor::user(ada), ada, "user", MISSING).await.unwrap();
        prove(&phones, &sms, tenant, bob, "+84987654321").await;
        assert_eq!(ask(&phones, tenant, ada).await, None);
        assert_eq!(ask(&phones, tenant, bob).await, OWNER_MOBILE);
    })
    .await
    .unwrap();
}

/// Module `auth` thật công bố hợp đồng: module khác lấy được bằng `require`.
#[tokio::test]
async fn module_auth_cong_bo_hop_dong() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ada = person(&services, &services.tenant, "ada@example.com").await;
        let phones = phones(&services, &Arc::new(FakeSmsSender::new()));
        phones.set_verified(&services.tenant, Actor::system(), ada, MOBILE, MISSING).await.unwrap();
        let accounts = app.api::<dyn AccountVerification>().unwrap();
        assert_eq!(
            ask(accounts.as_ref(), &services.tenant, ada).await,
            Some(PhoneVerification::by_administrator(true))
        );
    })
    .await
    .unwrap();
}
