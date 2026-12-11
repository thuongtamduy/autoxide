//! Lượt chờ mã MFA và điều đã chứng minh: lượt chỉ mở khi mật khẩu vừa kiểm còn là mật khẩu hiện tại; khoá tài khoản xoá
//! lượt đang mở; mở phiên ngay sau khi tạo tài khoản không phụ thuộc bản sao đọc. Cả SQLite và Postgres.

use super::*;
use autoxide_testkit::TestDatabase;

use crate::mfa::service::tests::code_at;
use crate::testing::Services;
use crate::user::{NewUser, UserChanges};

const PASSWORD: &str = "correct horse battery staple";

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

async fn password_hash(services: &Services, user: Uuid) -> Option<String> {
    use crate::user::entity::UserRow;
    use autoxide_kernel::db::Queries as _;
    let read = services.tenant.db().read_latest();
    let row = read.find::<UserRow>().filter(UserRow::ID.eq(user)).one().await.unwrap().unwrap();
    row.password_hash
}

/// Ada có mật khẩu và đã bật TOTP. Trả id của Ada và secret TOTP.
async fn ada_with_totp(services: &Services) -> (Uuid, String) {
    let tenant = &services.tenant;
    let input = NewUser {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let ada = services.users.create(tenant, Actor::system(), input).await.unwrap();
    let setup = services.mfa.start_totp(tenant, ada.id, &ada.email).await.unwrap();
    let code = code_at(&setup.secret, unix_now());
    services.mfa.confirm_totp(tenant, ada.id, &code, None).await.unwrap();
    (ada.id, setup.secret)
}

/// Mật khẩu đã kiểm đúng, rồi chủ tài khoản đổi mật khẩu trước khi lượt chờ mã được mở: không mở (lần đổi đã xoá mọi
/// lượt đang chờ, lượt mở sau đó không được sống sót). Mật khẩu chưa đổi thì mở như thường.
#[tokio::test]
async fn doi_mat_khau_truoc_khi_mo_luot_cho_ma_thi_khong_mo() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (id, _) = ada_with_totp(&services).await;
        let checked = password_hash(&services, id).await.unwrap();
        services
            .users
            .write_password(
                tenant,
                Actor::user(id),
                id,
                "new_password",
                "a long and unusual passphrase".to_owned(),
                crate::user::PasswordWrite::Change,
            )
            .await
            .unwrap();
        let stale = services.sessions.open_challenge(tenant, id, &Proof::Password(checked)).await;
        assert_eq!(stale.err().unwrap().code(), "auth.invalid_credentials");
        let current = password_hash(&services, id).await.unwrap();
        let fresh = services.sessions.open_challenge(tenant, id, &Proof::Password(current)).await;
        assert!(matches!(fresh.unwrap(), LoginOutcome::MfaRequired { .. }));
    })
    .await
    .unwrap();
}

/// Như trên qua đường đăng nhập thật (`login_in`): bản sao đọc trễ (`freeze_reads`) còn giữ mật khẩu cũ nên bước kiểm mật
/// khẩu qua, nhưng lượt chờ mã không mở (bước mở kiểm lại trong transaction).
#[tokio::test]
async fn dang_nhap_bang_mat_khau_vua_doi_khong_mo_luot_cho_ma() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (id, _) = ada_with_totp(&services).await;
        test.freeze_reads(&services.database).await.unwrap();
        services
            .users
            .write_password(
                tenant,
                Actor::user(id),
                id,
                "new_password",
                "a long and unusual passphrase".to_owned(),
                crate::user::PasswordWrite::Change,
            )
            .await
            .unwrap();
        let stale = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
        assert_eq!(stale.err().unwrap().code(), "auth.invalid_credentials");
    })
    .await
    .unwrap();
}

/// Lượt chờ mã mở trước khi tài khoản bị khoá không dùng được sau khi mở khoá lại.
#[tokio::test]
async fn khoa_roi_mo_khoa_thi_luot_cho_ma_cu_het() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (id, secret) = ada_with_totp(&services).await;
        let outcome =
            services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await.unwrap();
        let LoginOutcome::MfaRequired { mfa_token, .. } = outcome else {
            panic!("expected an MFA challenge")
        };
        for disabled in [true, false] {
            let changes = UserChanges { disabled: Some(disabled), ..Default::default() };
            services.users.update(tenant, Actor::system(), id, changes, None).await.unwrap();
        }
        let code = code_at(&secret, unix_now() + 30);
        let refused = services.sessions.complete_mfa(Some(tenant), &mfa_token, &code, None).await;
        assert_eq!(refused.err().unwrap().code(), "auth.invalid_mfa_token");
    })
    .await
    .unwrap();
}

/// Tài khoản vừa tạo mà bản sao đọc chưa thấy (`freeze_reads`): mở phiên vẫn được — người dùng đọc trên bản mới nhất.
#[tokio::test]
async fn mo_phien_ngay_sau_khi_tao_tai_khoan_khong_phu_thuoc_ban_sao() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        test.freeze_reads(&services.database).await.unwrap();
        let input = NewUser {
            email: "grace@example.com".to_owned(),
            name: "Grace".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let grace = services.users.create(tenant, Actor::system(), input).await.unwrap();
        let hash = password_hash(&services, grace.id).await;
        let outcome = services.sessions.login_with_link(tenant, grace.id, hash, None).await;
        assert!(matches!(outcome.unwrap(), LoginOutcome::Tokens(_)));
    })
    .await
    .unwrap();
}
