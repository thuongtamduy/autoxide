use super::*;
use autoxide_kernel::error::ErrorKind;
use autoxide_testkit::TestDatabase;

use crate::mfa::service::tests::code_at;
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

/// Ada đã bật MFA. Trả về service, secret TOTP và recovery code.
async fn setup(test: &TestDatabase) -> (Arc<SessionService>, String, Vec<String>, TenantContext) {
    let services = crate::testing::services(test).await;
    let tenant = services.tenant.clone();
    let ada = services
        .users
        .create(
            &tenant,
            Actor::system(),
            NewUser {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: Some(PASSWORD.to_owned()),
            },
        )
        .await
        .unwrap();
    let setup = services.mfa.start_totp(&tenant, ada.id, &ada.email).await.unwrap();
    let codes = services
        .mfa
        .confirm_totp(&tenant, ada.id, &code_at(&setup.secret, unix_now()), None)
        .await
        .unwrap();
    (services.sessions, setup.secret, codes, tenant)
}

async fn challenge(sessions: &SessionService, tenant: &TenantContext) -> String {
    match sessions.login(tenant, "ada@example.com", PASSWORD, None).await.unwrap() {
        LoginOutcome::MfaRequired { mfa_token, expires_in } => {
            assert_eq!(expires_in, 300);
            mfa_token
        }
        LoginOutcome::Tokens(_) => panic!("expected an MFA challenge"),
    }
}

#[tokio::test]
async fn dung_mat_khau_thi_con_phai_nhap_ma() {
    TestDatabase::run(async |test| {
        let (sessions, secret, _, tenant) = setup(test).await;

        let mfa_token = challenge(&sessions, &tenant).await;
        let code = code_at(&secret, unix_now() + 30);
        let (_, tokens) =
            sessions.complete_mfa(Some(&tenant), &mfa_token, &code, None).await.unwrap();

        assert!(
            sessions
                .authenticate(&tenant, Some(&format!("Bearer {}", tokens.access_token)))
                .await
                .is_ok()
        );
        // Mỗi lượt chỉ cấp token một lần.
        let again =
            sessions.complete_mfa(Some(&tenant), &mfa_token, &code, None).await.unwrap_err();
        assert_eq!(again.code(), "auth.invalid_mfa_token");
        let unknown = sessions.complete_mfa(Some(&tenant), "nope", &code, None).await.unwrap_err();
        assert_eq!(unknown.code(), "auth.invalid_mfa_token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_nhap_bang_recovery_code() {
    TestDatabase::run(async |test| {
        let (sessions, _, codes, tenant) = setup(test).await;

        let mfa_token = challenge(&sessions, &tenant).await;
        sessions.complete_mfa(Some(&tenant), &mfa_token, &codes[0], None).await.unwrap();

        let mfa_token = challenge(&sessions, &tenant).await;
        let reused =
            sessions.complete_mfa(Some(&tenant), &mfa_token, &codes[0], None).await.unwrap_err();
        assert_eq!(reused.code(), "auth.invalid_mfa_code");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doan_ma_sai_bi_gioi_han() {
    TestDatabase::run(async |test| {
        let (sessions, _, _, tenant) = setup(test).await;
        let mfa_token = challenge(&sessions, &tenant).await;

        for _ in 0..5 {
            let error =
                sessions.complete_mfa(Some(&tenant), &mfa_token, "000000", None).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unauthenticated);
            assert_eq!(error.code(), "auth.invalid_mfa_code");
        }

        // Hết lượt nhập sai của token này…
        let used_up =
            sessions.complete_mfa(Some(&tenant), &mfa_token, "000000", None).await.unwrap_err();
        assert_eq!(used_up.code(), "auth.invalid_mfa_token");
        // …và các lần sai được đếm theo tài khoản: lượt mới (đúng mật khẩu) cũng bị chặn nhập mã.
        let fresh = challenge(&sessions, &tenant).await;
        let locked =
            sessions.complete_mfa(Some(&tenant), &fresh, "000000", None).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
    })
    .await
    .unwrap();
}

/// Nhiều request hoàn tất CÙNG một lượt với cùng một mã đúng: đúng một bên nhận
/// token — trên cả hai database.
#[tokio::test]
async fn hoan_tat_dong_thoi_chi_mot_ben_nhan_token() {
    TestDatabase::run(async |test| {
        let (sessions, secret, _, tenant) = setup(test).await;
        let mfa_token = challenge(&sessions, &tenant).await;
        let code = code_at(&secret, unix_now() + 30);

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let sessions = sessions.clone();
                let (mfa_token, code) = (mfa_token.clone(), code.clone());
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    sessions.complete_mfa(Some(&tenant), &mfa_token, &code, None).await
                })
            })
            .collect();
        let mut signed_in = 0;
        for attempt in attempts {
            if attempt.await.unwrap().is_ok() {
                signed_in += 1;
            }
        }

        assert_eq!(signed_in, 1);
    })
    .await
    .unwrap();
}

/// Rà soát bảo mật 2026-11 (M-8): tài khoản giữ role đòi MFA mà yếu tố thứ hai duy nhất là passkey
/// không mở được phiên chỉ bằng mật khẩu (hay link / nhà cung cấp ngoài) — trước đây phiên đó mang
/// đủ quyền của role. Bật TOTP thì đăng nhập mật khẩu hỏi mã như thường.
#[tokio::test]
async fn role_doi_mfa_chi_co_passkey_thi_khong_dang_nhap_bang_mat_khau() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let input = NewUser {
            email: "bob@example.com".to_owned(),
            name: "Bob".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let bob = services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&tenant, Actor::system(), role).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), bob.id, vec![role.id])
            .await
            .unwrap();
        // Chưa có yếu tố thứ hai: đăng nhập được (quyền của role bị giữ, như trước).
        assert!(services.sessions.login(&tenant, "bob@example.com", PASSWORD, None).await.is_ok());

        let mut device = crate::passkey::testing::SoftAuthenticator::new(9);
        let ceremony =
            services.passkeys.start_registration(&tenant, bob.id, PASSWORD).await.unwrap();
        let credential = device.register(&ceremony.options);
        services
            .passkeys
            .finish_registration(&tenant, bob.id, ceremony.id, "Laptop", &credential)
            .await
            .unwrap();
        let refused =
            services.sessions.login(&tenant, "bob@example.com", PASSWORD, None).await.unwrap_err();
        assert_eq!(refused.code(), "auth.passkey_required");
        assert_eq!(refused.kind(), ErrorKind::Forbidden);
        let hash = password_hash_of(&services, bob.id).await;
        let refused =
            services.sessions.login_with_link(&tenant, bob.id, hash, None).await.unwrap_err();
        assert_eq!(refused.code(), "auth.passkey_required");

        // Bật TOTP: mật khẩu rồi mã, như mọi tài khoản có MFA.
        let setup = services.mfa.start_totp(&tenant, bob.id, &bob.email).await.unwrap();
        services
            .mfa
            .confirm_totp(&tenant, bob.id, &code_at(&setup.secret, unix_now()), None)
            .await
            .unwrap();
        let outcome =
            services.sessions.login(&tenant, "bob@example.com", PASSWORD, None).await.unwrap();
        assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }));
    })
    .await
    .unwrap();
}

/// Bob giữ role đòi MFA, yếu tố thứ hai duy nhất là passkey. Trả id của Bob.
pub(crate) async fn passkey_only_treasurer(services: &crate::testing::Services) -> Uuid {
    let input = NewUser {
        email: "bob@example.com".to_owned(),
        name: "Bob".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let bob = services.users.create(&services.tenant, Actor::system(), input).await.unwrap();
    grant_mfa_role_and_passkey(services, bob.id).await;
    bob.id
}

/// Thêm passkey cho `user` (qua `finish_registration`; mật khẩu [`PASSWORD`]) rồi cấp một role đòi MFA. Passkey thêm
/// TRƯỚC: yếu tố đầu tiên của tài khoản đã bị role đòi MFA (email đã xác minh) cần token qua mail, không mật khẩu.
pub(crate) async fn grant_mfa_role_and_passkey(services: &crate::testing::Services, user: Uuid) {
    let tenant = &services.tenant;
    let mut device = crate::passkey::testing::SoftAuthenticator::new(user.as_bytes()[15]);
    let ceremony = services.passkeys.start_registration(tenant, user, PASSWORD).await.unwrap();
    let credential = device.register(&ceremony.options);
    services
        .passkeys
        .finish_registration(tenant, user, ceremony.id, "Laptop", &credential)
        .await
        .unwrap();
    let role = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: true,
        name: format!("treasurer-{}", user.simple()),
        description: String::new(),
        permissions: vec!["auth.users.read".to_owned()],
        grants: Vec::new(),
    };
    let role = services.roles.create(tenant, Actor::system(), role).await.unwrap();
    services.roles.set_user_roles(tenant, Actor::system(), user, vec![role.id]).await.unwrap();
}

/// Đặt lại mật khẩu qua mail trên tài khoản mà passkey là yếu tố thứ hai duy nhất của role đòi MFA:
/// passkey giữ lại, mật khẩu mới vẫn không mở được phiên (không thành đường vượt MFA).
#[tokio::test]
async fn dat_lai_mat_khau_giu_passkey_cua_role_doi_mfa() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let bob = passkey_only_treasurer(&services).await;
        let fresh = "a brand new password for bob".to_owned();
        services
            .users
            .recover_password(&tenant, Actor::user(bob), bob, fresh.clone())
            .await
            .unwrap();
        assert!(crate::role::passkey_required(&tenant, bob, false).await.unwrap(), "passkey còn");
        let refused =
            services.sessions.login(&tenant, "bob@example.com", &fresh, None).await.unwrap_err();
        assert_eq!(refused.code(), "auth.passkey_required");
    })
    .await
    .unwrap();
}

/// Role đòi MFA mà chưa bật yếu tố thứ hai: quyền của role bị giữ, và lỗi nói rõ phải bật MFA
/// (`mfa_enrollment_required`) thay vì `permission_denied` chung. Bật TOTP thì có quyền.
#[tokio::test]
async fn quyen_cua_role_doi_mfa_chua_bat_mfa_bao_loi_rieng() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let input = NewUser {
            email: "bob@example.com".to_owned(),
            name: "Bob".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let bob = services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&tenant, Actor::system(), role).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), bob.id, vec![role.id])
            .await
            .unwrap();
        let (_, principal) = services.roles.user_principal(&tenant, bob.id).await.unwrap().unwrap();
        let refused = principal.require(&crate::permissions::USERS_READ).unwrap_err();
        assert_eq!(refused.code(), "mfa_enrollment_required");
        assert_eq!(refused.kind(), ErrorKind::Forbidden);
        // Permission không đến từ role đòi MFA: vẫn là lỗi chung.
        let other = principal.require(&crate::permissions::USERS_MANAGE).unwrap_err();
        assert_eq!(other.code(), "permission_denied");

        let setup = services.mfa.start_totp(&tenant, bob.id, &bob.email).await.unwrap();
        services
            .mfa
            .confirm_totp(&tenant, bob.id, &code_at(&setup.secret, unix_now()), None)
            .await
            .unwrap();
        let (_, principal) = services.roles.user_principal(&tenant, bob.id).await.unwrap().unwrap();
        assert!(principal.require(&crate::permissions::USERS_READ).is_ok());
    })
    .await
    .unwrap();
}

/// Qua REST (lớp kiểm permission trước handler): quyền của role đòi MFA bị giữ thì 403
/// `mfa_enrollment_required`, không phải `permission_denied`.
#[tokio::test]
async fn rest_bao_mfa_enrollment_required() {
    use autoxide_testkit::TestApp;
    use autoxide_testkit::http::StatusCode;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn autoxide_kernel::unstable::mail::Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .provide::<dyn autoxide_kernel::unstable::mail::Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = services.tenant.clone();
        let input = NewUser {
            email: "bob@example.com".to_owned(),
            name: "Bob".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let bob = services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&tenant, Actor::system(), role).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), bob.id, vec![role.id])
            .await
            .unwrap();
        let body = serde_json::json!({"email": "bob@example.com", "password": PASSWORD});
        let login = app.post("/api/v1/auth/login").json(body).send().await.unwrap();
        assert_eq!(login.status_code(), StatusCode::OK, "{}", login.text());
        let token = login.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let listed = app.get("/api/v1/auth/users").token(&token).send().await.unwrap();
        assert_eq!(listed.status_code(), StatusCode::FORBIDDEN, "{}", listed.text());
        assert_eq!(listed.json()["code"], "mfa_enrollment_required", "{}", listed.text());
        // Permission không đến từ role đòi MFA: lỗi chung như cũ.
        let roles = app.get("/api/v1/auth/roles").token(&token).send().await.unwrap();
        assert_eq!(roles.json()["code"], "permission_denied", "{}", roles.text());
    })
    .await
    .unwrap();
}

/// Role `admin` (mọi permission) bật đòi MFA: quản trị viên chưa có MFA bị giữ mọi quyền của nó, lỗi
/// `mfa_enrollment_required`.
#[tokio::test]
async fn admin_doi_mfa_chua_bat_mfa_bao_loi_rieng() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let input = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let boss = services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let first = autoxide_kernel::pagination::PageRequest::first(
            200,
            autoxide_kernel::pagination::Order::Asc,
        );
        let page = services.roles.list(&tenant, &first).await.unwrap();
        let admin = page.data.into_iter().find(|role| role.all_permissions).unwrap();
        let strict = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: admin.name.clone(),
            description: admin.description.clone(),
            permissions: Vec::new(),
            grants: Vec::new(),
        };
        services.roles.update(&tenant, Actor::system(), admin.id, strict, None).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), boss.id, vec![admin.id])
            .await
            .unwrap();
        let (_, principal) =
            services.roles.user_principal(&tenant, boss.id).await.unwrap().unwrap();
        for permission in [crate::permissions::USERS_READ, crate::permissions::USERS_MANAGE] {
            let refused = principal.require(&permission).unwrap_err();
            assert_eq!(refused.code(), "mfa_enrollment_required", "{}", permission.name());
        }
    })
    .await
    .unwrap();
}

/// Kiểm thử bảo mật vòng 2: refresh của một phiên khác chạy CÙNG LÚC với lần bật TOTP. Thứ tự nào cũng vậy, phiên đó
/// không còn làm mới được sau khi TOTP bật (refresh xong trước thì token nó vừa cấp bị thu hồi; sau thì bị từ chối);
/// phiên đang bật giữ nguyên. Cả hai khoá dòng người dùng trước: không deadlock trên Postgres.
#[tokio::test]
async fn bat_totp_dong_thoi_voi_refresh_cua_phien_khac() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let input = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let ada = services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let sessions = services.sessions.clone();
        let login = async || match sessions.login(&tenant, "ada@example.com", PASSWORD, None).await
        {
            Ok(LoginOutcome::Tokens(tokens)) => tokens,
            other => panic!("{other:?}"),
        };
        for round in 0..3 {
            if round > 0 {
                // Tắt lại (như quản trị viên đặt lại) để đăng nhập bằng mật khẩu được lần nữa.
                services.mfa.reset(&tenant, Actor::system(), ada.id).await.unwrap();
            }
            let here = login().await;
            let elsewhere = login().await;
            let setup = services.mfa.start_totp(&tenant, ada.id, &ada.email).await.unwrap();
            let code = code_at(&setup.secret, unix_now());
            let (confirmed, refreshed) = tokio::join!(
                services.mfa.confirm_totp(&tenant, ada.id, &code, Some(here.session_id)),
                sessions.refresh(Some(&tenant), &elsewhere.refresh_token),
            );
            confirmed.unwrap();
            if let Ok(tokens) = refreshed {
                let again = sessions.refresh(Some(&tenant), &tokens.refresh_token).await;
                assert_eq!(again.unwrap_err().code(), "auth.invalid_refresh_token");
            }
            let again = sessions.refresh(Some(&tenant), &elsewhere.refresh_token).await;
            assert!(again.is_err());
            sessions.refresh(Some(&tenant), &here.refresh_token).await.unwrap();
        }
    })
    .await
    .unwrap();
}

async fn password_hash_of(services: &crate::testing::Services, user: Uuid) -> Option<String> {
    use crate::user::entity::UserRow;
    use autoxide_kernel::db::Queries as _;
    let read = services.tenant.db().read_latest();
    let row = read.find::<UserRow>().filter(UserRow::ID.eq(user)).one().await.unwrap().unwrap();
    row.password_hash
}
