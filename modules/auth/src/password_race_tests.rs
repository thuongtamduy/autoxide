//! Đổi mật khẩu, đặt lại mật khẩu, khoá tài khoản: mọi thứ đang chờ phát trước đó hết dùng được; đổi và đặt lại chạy
//! song song luôn ra một kết quả nhất quán. Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::testing::Services;
use crate::user::{NewUser, UserChanges};

const PASSWORD: &str = "correct horse battery staple";
const CHANGED: &str = "a changed and long passphrase";
const RESET: &str = "a reset and long passphrase";

/// Mọi loại token một lần mở được cửa vào của tài khoản.
const PURPOSES: [&str; 4] = ["password_reset", "login_link", "reauth", "email_verification"];

async fn ada(services: &Services) -> Uuid {
    let input = NewUser {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Phát một token `purpose` cho `user` (như mail đặt lại / link đăng nhập / xác nhận lại).
async fn issue(tenant: &TenantContext, purpose: &str, user: Uuid) -> String {
    let transaction = tenant.db().begin_write().await.unwrap();
    let ttl = Duration::from_mins(30);
    let issued = OneTimeTokens::new("auth")
        .issue(&transaction, tenant, purpose, &user.to_string(), None, ttl)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    autoxide_kernel::unstable::tenancy::link_token(tenant, &issued.token)
}

/// Token `purpose` còn dùng được không (không tiêu nó).
async fn usable(tenant: &TenantContext, purpose: &str, token: &str) -> bool {
    let read = tenant.db().read_latest();
    OneTimeTokens::new("auth").peek(&read, tenant, purpose, token).await.unwrap().is_some()
}

/// Mỗi loại token, một lượt chờ mã MFA và một mã đồng ý "xem như" đang chờ cho `user`.
async fn pending(services: &Services, user: Uuid) -> Vec<(&'static str, String)> {
    let tenant = &services.tenant;
    let mut tokens = Vec::new();
    for purpose in PURPOSES {
        tokens.push((purpose, issue(tenant, purpose, user).await));
    }
    let transaction = tenant.db().begin_write().await.unwrap();
    crate::session::challenge::open_in(&transaction, tenant, user, Timestamp::now()).await.unwrap();
    let now = Timestamp::now();
    let consent = crate::view_as::ViewAsConsentRow {
        tenant_id: TenantKey::new(tenant.id()),
        id: Uuid::now_v7(),
        user_id: user,
        code_hash: "0".repeat(64),
        failures: 0,
        expires_at: now + Duration::from_mins(30),
        used_at: None,
        created_at: now,
    };
    transaction.insert(consent).exec().await.unwrap();
    transaction.commit().await.unwrap();
    tokens
}

async fn assert_nothing_pending(services: &Services, tokens: &[(&str, String)]) {
    let tenant = &services.tenant;
    for (purpose, token) in tokens {
        // Token trong mail mang khách; bảng giữ băm của phần thô.
        let raw = token.rsplit('.').next().unwrap();
        assert!(!usable(tenant, purpose, raw).await, "{purpose} still usable");
    }
    let database = &services.database;
    assert_eq!(crate::testing::count_rows(database, "auth_mfa_challenge").await, 0);
    assert_eq!(crate::testing::count_rows(database, "auth_view_as_consents").await, 0);
}

/// Tự đổi mật khẩu (chế độ thường, giữ API key): token đặt lại, link đăng nhập, xác nhận lại, xác minh email, lượt
/// chờ mã MFA phát trước đó đều hết dùng được; token đặt lại cũ không đặt được mật khẩu nữa.
#[tokio::test]
async fn doi_mat_khau_thu_hoi_moi_token_dang_cho() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        let tokens = pending(&services, user).await;
        let reset = tokens[0].1.clone();

        services
            .sessions
            .change_password(tenant, user, PASSWORD, CHANGED.to_owned(), false, None)
            .await
            .unwrap();

        assert_nothing_pending(&services, &tokens).await;
        let refused =
            services.resets.confirm(Some(tenant), &reset, RESET.to_owned()).await.unwrap_err();
        assert_eq!(refused.code(), "auth.invalid_reset_token");
        services.sessions.check_password(tenant, user, CHANGED).await.unwrap();
    })
    .await
    .unwrap();
}

/// Khoá tài khoản (quản trị viên): như đổi mật khẩu, mọi thứ đang chờ hết — mở khoá lại không làm chúng sống lại.
#[tokio::test]
async fn khoa_tai_khoan_thu_hoi_moi_token_dang_cho() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        let tokens = pending(&services, user).await;

        let disable = UserChanges { disabled: Some(true), ..UserChanges::default() };
        services.users.update(tenant, Actor::system(), user, disable, None).await.unwrap();
        let enable = UserChanges { disabled: Some(false), ..UserChanges::default() };
        services.users.update(tenant, Actor::system(), user, enable, None).await.unwrap();

        assert_nothing_pending(&services, &tokens).await;
    })
    .await
    .unwrap();
}

/// Đặt lại mật khẩu: token đặt lại khác và mọi thứ đang chờ hết.
#[tokio::test]
async fn dat_lai_mat_khau_thu_hoi_moi_token_dang_cho() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        let used = issue(tenant, "password_reset", user).await;
        let tokens = pending(&services, user).await;

        services.resets.confirm(Some(tenant), &used, RESET.to_owned()).await.unwrap();

        assert_nothing_pending(&services, &tokens).await;
        services.sessions.check_password(tenant, user, RESET).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đổi mật khẩu (bằng mật khẩu cũ) và đặt lại mật khẩu (bằng token phát trước) cùng lúc, nhiều vòng: đúng MỘT bên
/// thắng, mật khẩu cuối là của bên thắng, mật khẩu cũ và token cũ không còn dùng được — trên cả hai database.
#[tokio::test]
async fn doi_va_dat_lai_mat_khau_dong_thoi_nhat_quan() {
    TestDatabase::run(async |test| {
        let services = Arc::new(crate::testing::services(test).await);
        let tenant = services.tenant.clone();
        let user = ada(&services).await;
        let mut current = PASSWORD.to_owned();
        for round in 0..6 {
            let token = issue(&tenant, "password_reset", user).await;
            let changed = format!("{CHANGED} {round}");
            let reset = format!("{RESET} {round}");
            let change = {
                let (services, old, new) = (services.clone(), current.clone(), changed.clone());
                tokio::spawn(async move {
                    let tenant = &services.tenant;
                    services.sessions.change_password(tenant, user, &old, new, false, None).await
                })
            };
            let confirm = {
                let (services, token, new) = (services.clone(), token.clone(), reset.clone());
                tokio::spawn(async move {
                    services.resets.confirm(Some(&services.tenant), &token, new).await
                })
            };
            let change = change.await.unwrap();
            let confirm = confirm.await.unwrap();
            let winner = match (&change, &confirm) {
                (Ok(_), Err(error)) => {
                    assert_eq!(error.code(), "auth.invalid_reset_token");
                    changed
                }
                (Err(error), Ok(())) => {
                    assert_eq!(error.code(), "auth.wrong_password");
                    reset
                }
                other => panic!("round {round}: exactly one side must win: {other:?}"),
            };
            let sessions = &services.sessions;
            sessions.check_password(&tenant, user, &winner).await.unwrap();
            let old = sessions.check_password(&tenant, user, &current).await.unwrap_err();
            assert_eq!(old.code(), "auth.wrong_password");
            let raw = token.rsplit('.').next().unwrap();
            assert!(!usable(&tenant, "password_reset", raw).await);
            current = winner;
        }
    })
    .await
    .unwrap();
}

/// Mật khẩu cũ không xác nhận lại được ngay sau khi đổi, dù bản đọc trễ còn giữ hash cũ.
#[tokio::test]
async fn mat_khau_cu_khong_xac_nhan_lai_duoc_du_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        test.freeze_reads(&services.database).await.unwrap();
        services
            .sessions
            .change_password(tenant, user, PASSWORD, CHANGED.to_owned(), false, None)
            .await
            .unwrap();
        let proof = crate::reauth::Proof::Password(PASSWORD.to_owned());
        let language = autoxide_kernel::i18n::Language::En;
        let refused = services.reauth.issue(tenant, user, proof, language).await.err().unwrap();
        assert_eq!(refused.code(), "auth.wrong_password");
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá giữa lúc kiểm mật khẩu hiện tại và lúc ghi: mật khẩu không đổi (mở khoá lại vẫn là mật khẩu cũ).
#[tokio::test]
async fn tai_khoan_vua_khoa_thi_khong_tu_doi_mat_khau() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        let (_, checked) = services.sessions.check_password(tenant, user, PASSWORD).await.unwrap();
        let disable = UserChanges { disabled: Some(true), ..UserChanges::default() };
        services.users.update(tenant, Actor::system(), user, disable, None).await.unwrap();
        let mode = crate::user::PasswordWrite::Change;
        let refused = services
            .users
            .write_password_if(
                tenant,
                Actor::user(user),
                user,
                "new_password",
                CHANGED.to_owned(),
                mode,
                Some(&checked),
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.wrong_password");
        let enable = UserChanges { disabled: Some(false), ..UserChanges::default() };
        services.users.update(tenant, Actor::system(), user, enable, None).await.unwrap();
        services.sessions.check_password(tenant, user, PASSWORD).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đặt lại mật khẩu đua với khoá tài khoản (cả hai ghi dòng người dùng và token): không bên nào gặp lỗi database
/// (thứ tự khoá chung — không deadlock trên Postgres); khoá trước thì token hết dùng được.
#[tokio::test]
async fn dat_lai_mat_khau_dong_thoi_voi_khoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let services = Arc::new(crate::testing::services(test).await);
        let tenant = services.tenant.clone();
        let user = ada(&services).await;
        for round in 0..8 {
            let token = issue(&tenant, "password_reset", user).await;
            let confirm = {
                let (services, token) = (services.clone(), token.clone());
                tokio::spawn(async move {
                    let new = format!("{RESET} {round}");
                    services.resets.confirm(Some(&services.tenant), &token, new).await
                })
            };
            let lock = {
                let services = services.clone();
                tokio::spawn(async move {
                    let disable = UserChanges { disabled: Some(true), ..UserChanges::default() };
                    let tenant = &services.tenant;
                    services.users.update(tenant, Actor::system(), user, disable, None).await
                })
            };
            if let Err(error) = confirm.await.unwrap() {
                assert_eq!(error.code(), "auth.invalid_reset_token", "round {round}: {error:?}");
            }
            lock.await.unwrap().unwrap();
            let enable = UserChanges { disabled: Some(false), ..UserChanges::default() };
            services.users.update(&tenant, Actor::system(), user, enable, None).await.unwrap();
        }
    })
    .await
    .unwrap();
}
