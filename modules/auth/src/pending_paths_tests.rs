//! Tài khoản tự đăng ký chưa xác minh email không thêm được cửa vào bền qua TOTP và passkey: mỗi test chạm đúng một lần
//! kiểm (lần đọc sớm trước bước xác nhận lại, hay lần kiểm dưới khoá dòng khi ghi) và đỏ nếu bỏ lần kiểm đó. Cả SQLite
//! và Postgres.

use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::passkey::testing::SoftAuthenticator;
use crate::testing::Services;

const PASSWORD: &str = "correct horse battery staple";
const PENDING: &str = "auth.email_verification_required";

async fn ada(services: &Services) -> Uuid {
    let ada = NewAccount {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: false,
    };
    Accounts::create(services.users.as_ref(), &services.tenant, ada).await.unwrap().id
}

async fn mark_pending(services: &Services, user: Uuid) {
    let transaction = services.tenant.db().begin_write().await.unwrap();
    crate::pending_registration::mark_pending_in(&transaction, &services.tenant, user)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

/// `POST /me/mfa/totp`: bị từ chối trước bước kiểm mật khẩu (mật khẩu sai cũng chỉ thấy lỗi chờ xác minh, không tính
/// vào lần sai), và chính bước sinh secret (`MfaService::start_totp`, dưới khoá dòng) cũng từ chối.
#[tokio::test]
async fn bat_dau_totp_bi_chan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let user = ada(&services).await;
        mark_pending(&services, user).await;
        let tenant = &services.tenant;

        let early =
            services.sessions.start_totp(tenant, user, "not the password").await.unwrap_err();
        assert_eq!(early.code(), PENDING, "lần kiểm sớm trước bước xác nhận lại");
        let locked = services.mfa.start_totp(tenant, user, "ada@example.com").await.unwrap_err();
        assert_eq!(locked.code(), PENDING, "lần kiểm dưới khoá dòng");
    })
    .await
    .unwrap();
}

/// `POST /me/mfa/totp/confirm`: TOTP mở trước khi tài khoản ở trạng thái chờ không xác nhận được (lần kiểm dưới khoá
/// dòng của `confirm_totp`).
#[tokio::test]
async fn xac_nhan_totp_bi_chan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let user = ada(&services).await;
        let tenant = &services.tenant;
        let setup = services.mfa.start_totp(tenant, user, "ada@example.com").await.unwrap();
        mark_pending(&services, user).await;

        let code = crate::mfa::service::tests::code_at(&setup.secret, unix_now());
        let refused = services.mfa.confirm_totp(tenant, user, &code, None).await.unwrap_err();
        assert_eq!(refused.code(), PENDING);
        assert!(!services.mfa.status(tenant, user).await.unwrap().totp_enabled);
    })
    .await
    .unwrap();
}

/// `POST /me/passkeys/registration`: không mở nghi thức, từ chối trước bước kiểm mật khẩu.
#[tokio::test]
async fn bat_dau_dang_ky_passkey_bi_chan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let user = ada(&services).await;
        mark_pending(&services, user).await;

        let refused =
            services.passkeys.start_registration(&services.tenant, user, "not the password").await;
        assert_eq!(refused.err().map(|error| error.code().to_owned()).as_deref(), Some(PENDING));
    })
    .await
    .unwrap();
}

/// `POST /me/passkeys`: nghi thức mở trước khi tài khoản ở trạng thái chờ không lưu được passkey (lần kiểm dưới khoá
/// dòng của `finish_registration`).
#[tokio::test]
async fn ket_thuc_dang_ky_passkey_bi_chan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let user = ada(&services).await;
        let tenant = &services.tenant;
        let mut device = SoftAuthenticator::new(1);
        let ceremony = services.passkeys.start_registration(tenant, user, PASSWORD).await.unwrap();
        let credential = device.register(&ceremony.options);
        mark_pending(&services, user).await;

        let refused = services
            .passkeys
            .finish_registration(tenant, user, ceremony.id, "Phone", &credential)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), PENDING);
        assert_eq!(crate::testing::count_rows(&services.database, "auth_passkey").await, 0);
    })
    .await
    .unwrap();
}
