//! Test của link đăng nhập (`login_link.rs`). Chạy trên SQLite và Postgres.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Realm;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_testkit::TestDatabase;

use super::{LoginLinkJob, LoginLinks, SEND_LOGIN_LINK};
use crate::http::test_support::PASSWORD;
use crate::session::LoginOutcome;
use crate::testing::{Services, last_token, services, take_jobs};
use crate::user::NewUser;

fn links(services: &Services, enabled: bool) -> LoginLinks {
    LoginLinks {
        enabled,
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        users: services.users.clone(),
        sessions: services.sessions.clone(),
        mailer: services.mails.clone(),
        translations: autoxide_kernel::i18n::Translations::default(),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        links: Default::default(),
        url: None,
        minutes: 15,
        tenants: autoxide_testkit::tenant_directory(
            &services.database,
            &crate::testing::manifest(),
        ),
        forms: Default::default(),
        entitlements: Default::default(),
    }
}

async fn ada(services: &Services) -> uuid::Uuid {
    let input = NewUser {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Chạy các job gửi link đang chờ như worker.
async fn send(services: &Services, links: &LoginLinks) {
    for payload in take_jobs(services, SEND_LOGIN_LINK).await {
        let job: LoginLinkJob = serde_json::from_str(&payload).unwrap();
        links.send(&services.tenant, &job).await.unwrap();
    }
}

fn sent(services: &Services) -> usize {
    services.mails.sent().len()
}

#[tokio::test]
async fn link_dang_nhap_tra_loi_nhu_nhau_du_email_khong_co() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        ada(&services).await;
        let off = links(&services, false);
        let refused = off
            .request(
                &services.tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await;
        assert_eq!(refused.unwrap_err().code(), "auth.login_link_disabled");

        let links = links(&services, true);
        let tenant = &services.tenant;
        for email in ["ada@example.com", "nobody@example.com"] {
            let plain = links
                .request(tenant, email, Realm::Staff, false, Language::En, Default::default())
                .await
                .unwrap();
            assert_eq!(plain, None);
            let bound = links
                .request(tenant, email, Realm::Staff, true, Language::En, Default::default())
                .await
                .unwrap();
            assert_eq!(bound.map(|secret| secret.len()), Some(43), "{email}");
        }
        // Mỗi request một job, như nhau; mail chỉ tới tài khoản có thật (một lần, giãn cách).
        assert_eq!(take_jobs(&services, SEND_LOGIN_LINK).await.len(), 4);
        links
            .request(
                tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        links
            .request(
                tenant,
                "nobody@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        assert_eq!(sent(&services), 1);
        let (_, outcome) =
            links.confirm(Some(tenant), &last_token(&services), None, None).await.unwrap();
        assert!(matches!(outcome, LoginOutcome::Tokens(_)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_dang_nhap_van_hoi_mfa() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let user = ada(&services).await;
        // Email đã xác minh: link không gỡ TOTP (chỉ gỡ cửa của tài khoản chưa xác minh).
        let (tenant, email) = (&services.tenant, "ada@example.com");
        let transaction = tenant.db().begin_write().await.unwrap();
        let now = Timestamp::now();
        services.users.apply_verified_email(&transaction, user, email, now).await.unwrap();
        transaction.commit().await.unwrap();
        let setup =
            services.mfa.start_totp(&services.tenant, user, "ada@example.com").await.unwrap();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let code = crate::mfa::service::tests::code_at(&setup.secret, now);
        services.mfa.confirm_totp(&services.tenant, user, &code, None).await.unwrap();
        let links = links(&services, true);
        links
            .request(
                &services.tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        let (_, outcome) = links
            .confirm(Some(&services.tenant), &last_token(&services), None, None)
            .await
            .unwrap();
        assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "link không bỏ qua MFA");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_gan_thiet_bi_sai_secret_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        ada(&services).await;
        let links = links(&services, true);
        let tenant = &services.tenant;
        let secret = links
            .request(
                tenant,
                "ada@example.com",
                Realm::Staff,
                true,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap()
            .unwrap();
        send(&services, &links).await;
        let token = last_token(&services);
        let wrong = links.confirm(Some(tenant), &token, Some("not the secret"), None).await;
        assert_eq!(wrong.unwrap_err().code(), "auth.login_link_invalid");
        // Token đã bị dùng: secret đúng cũng không cứu được (không đoán thử mãi).
        let late = links.confirm(Some(tenant), &token, Some(&secret), None).await;
        assert_eq!(late.unwrap_err().code(), "auth.login_link_invalid");
    })
    .await
    .unwrap();
}

/// Người khác xin link gắn thiết bị của họ cho email của ada (kể cả quá trần link gắn thiết bị): lần ada tự xin ngay sau
/// đó (không gắn thiết bị) vẫn nhận link dùng được; xin lại lần nữa trong lúc giãn cách thì không gửi thêm.
#[tokio::test]
async fn link_gan_thiet_bi_khac_khong_chan_link_cua_chu() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        ada(&services).await;
        let links = links(&services, true);
        let tenant = &services.tenant;
        let request = async |bind: bool| {
            links
                .request(
                    tenant,
                    "ada@example.com",
                    Realm::Staff,
                    bind,
                    Language::En,
                    Default::default(),
                )
                .await
                .unwrap();
            send(&services, &links).await;
        };
        // Người lạ xin quá trần link gắn thiết bị: chỉ trần đó bị dùng hết.
        for _ in 0..super::BOUND_LINKS_PER_WINDOW + 2 {
            request(true).await;
        }
        let bound = usize::try_from(super::BOUND_LINKS_PER_WINDOW).unwrap();
        assert_eq!(sent(&services), bound);
        request(false).await;
        assert_eq!(sent(&services), bound + 1);
        let token = last_token(&services);
        request(false).await;
        assert_eq!(sent(&services), bound + 1);
        let (_, outcome) = links.confirm(Some(tenant), &token, None, None).await.unwrap();
        assert!(matches!(outcome, LoginOutcome::Tokens(_)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_dang_nhap_dung_mot_lan_dong_thoi() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        ada(&services).await;
        let links = Arc::new(links(&services, true));
        links
            .request(
                &services.tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        let token = last_token(&services);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (links, tenant, token) = (links.clone(), services.tenant.clone(), token.clone());
            tasks.push(tokio::spawn(async move {
                links.confirm(Some(&tenant), &token, None, None).await.is_ok()
            }));
        }
        let mut won = 0;
        for task in tasks {
            won += usize::from(task.await.unwrap());
        }
        assert_eq!(won, 1);
    })
    .await
    .unwrap();
}

/// Tài khoản chưa xác minh email (có thể do người khác đăng ký trước): mở link gửi tới email đó
/// thì email thành đã xác minh và mật khẩu, phiên đặt trước đó bị gỡ.
#[tokio::test]
async fn link_tren_tai_khoan_chua_xac_minh_go_mat_khau_cu() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        let early = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
        let LoginOutcome::Tokens(early) = early.unwrap() else { panic!("không MFA") };
        let links = links(&services, true);
        links
            .request(
                tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        let token = last_token(&services);
        links.confirm(Some(tenant), &token, None, None).await.unwrap();
        let user = services.users.get(tenant, id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_some(), "email đã xác minh");
        let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
        assert!(again.is_err(), "mật khẩu đặt trước khi xác minh bị gỡ");
        let refreshed = services.sessions.refresh(Some(tenant), &early.refresh_token).await;
        assert!(refreshed.is_err(), "phiên cũ bị thu hồi");
    })
    .await
    .unwrap();
}

/// Bật TOTP cho `user` (chưa xác minh email).
async fn enable_totp(services: &Services, user: uuid::Uuid) {
    let setup = services.mfa.start_totp(&services.tenant, user, "ada@example.com").await.unwrap();
    let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
    let code = crate::mfa::service::tests::code_at(&setup.secret, now);
    services.mfa.confirm_totp(&services.tenant, user, &code, None).await.unwrap();
}

/// Mở link vừa gửi tới ada.
async fn open_link(services: &Services, links: &LoginLinks) -> LoginOutcome {
    let tenant = &services.tenant;
    links
        .request(tenant, "ada@example.com", Realm::Staff, false, Language::En, Default::default())
        .await
        .unwrap();
    send(services, links).await;
    let (_, outcome) =
        links.confirm(Some(tenant), &last_token(services), None, None).await.unwrap();
    outcome
}

/// Tài khoản chưa xác minh email mà đã bật TOTP: link KHÔNG gỡ TOTP, vẫn hỏi mã; mật khẩu,
/// TOTP còn nguyên, email vẫn chưa xác minh.
#[tokio::test]
async fn link_tren_tai_khoan_chua_xac_minh_co_totp_van_hoi_mfa() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        enable_totp(&services, id).await;
        let links = links(&services, true);
        let outcome = open_link(&services, &links).await;
        assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "link không vượt MFA");
        assert!(services.mfa.status(tenant, id).await.unwrap().totp_enabled, "TOTP còn");
        let user = services.users.get(tenant, id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_none(), "không nhận tài khoản");
        let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
        assert!(matches!(again.unwrap(), LoginOutcome::MfaRequired { .. }), "mật khẩu còn");
    })
    .await
    .unwrap();
}

/// Tài khoản chưa xác minh email, giữ role đòi MFA và passkey là yếu tố thứ hai duy nhất: link không
/// gỡ passkey hay mật khẩu, và không mở phiên (`auth.login_link_passkey_required`).
#[tokio::test]
async fn link_tren_tai_khoan_chua_xac_minh_co_passkey_giu_nguyen() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        crate::session::grant_mfa_role_and_passkey(&services, id).await;
        let links = links(&services, true);
        links
            .request(
                tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        let refused = links.confirm(Some(tenant), &last_token(&services), None, None).await;
        assert_eq!(refused.unwrap_err().code(), "auth.login_link_passkey_required");
        assert!(crate::role::passkey_required(tenant, id, false).await.unwrap(), "passkey còn");
        let user = services.users.get(tenant, id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_none(), "không nhận tài khoản");
        let again = services.sessions.login(tenant, "ada@example.com", PASSWORD, None).await;
        assert_eq!(again.unwrap_err().code(), "auth.passkey_required", "mật khẩu còn");
    })
    .await
    .unwrap();
}

/// Passkey của tài khoản không giữ role đòi MFA không phải yếu tố thứ hai (đặt lại mật khẩu qua mail
/// cũng gỡ nó): link nhận tài khoản chưa xác minh như thường.
#[tokio::test]
async fn link_nhan_tai_khoan_chua_xac_minh_co_passkey_khong_role_mfa() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        let mut device = crate::passkey::testing::SoftAuthenticator::new(3);
        let ceremony = services.passkeys.start_registration(tenant, id, PASSWORD).await.unwrap();
        let credential = device.register(&ceremony.options);
        services
            .passkeys
            .finish_registration(tenant, id, ceremony.id, "Laptop", &credential)
            .await
            .unwrap();
        let links = links(&services, true);
        let outcome = open_link(&services, &links).await;
        assert!(matches!(outcome, LoginOutcome::Tokens(_)));
        let user = services.users.get(tenant, id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_some(), "đã nhận tài khoản");
        let transaction = tenant.db().begin_write().await.unwrap();
        assert!(!crate::passkey::any_in(&transaction, id).await.unwrap(), "passkey bị gỡ");
        transaction.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// TOTP bật dở (chưa xác nhận) không phải yếu tố thứ hai: link vẫn nhận tài khoản và bỏ nó.
#[tokio::test]
async fn link_nhan_tai_khoan_chua_xac_minh_co_totp_bat_do() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        services.mfa.start_totp(tenant, id, "ada@example.com").await.unwrap();
        let links = links(&services, true);
        let outcome = open_link(&services, &links).await;
        assert!(matches!(outcome, LoginOutcome::Tokens(_)));
        let user = services.users.get(tenant, id).await.unwrap().unwrap();
        assert!(user.email_verified_at.is_some(), "đã nhận tài khoản");
        let transaction = tenant.db().begin_write().await.unwrap();
        assert!(!crate::mfa::totp_enabled_in(&transaction, id).await.unwrap());
        transaction.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tài khoản mới chưa xác minh `email`, mật khẩu [`PASSWORD`], và token link đăng nhập của nó.
async fn fresh_with_link(
    services: &Services,
    links: &LoginLinks,
    email: &str,
) -> (uuid::Uuid, String) {
    let tenant = &services.tenant;
    let input = NewUser {
        email: email.to_owned(),
        name: "User".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
    links
        .request(tenant, email, Realm::Staff, false, Language::En, Default::default())
        .await
        .unwrap();
    send(services, links).await;
    (id, last_token(services))
}

/// Bật TOTP đồng thời với link nhận tài khoản chưa xác minh (hai task riêng, xuất phát cùng lúc qua
/// barrier): hoặc TOTP bật trước và link hỏi mã, hoặc link nhận trước và việc bật TOTP thất bại —
/// không bao giờ mở phiên không hỏi mã trong khi TOTP vẫn bật, hay gỡ TOTP vừa bật.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bat_totp_dong_thoi_voi_link_nhan_tai_khoan() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let links = Arc::new(links(&services, true));
        for round in 0..8 {
            let email = format!("user{round}@example.com");
            let (id, token) = fresh_with_link(&services, &links, &email).await;
            let tenant = services.tenant.clone();
            let setup = services.mfa.start_totp(&tenant, id, &email).await.unwrap();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let code = crate::mfa::service::tests::code_at(&setup.secret, now);
            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            let enable = tokio::spawn({
                let (mfa, tenant, barrier) =
                    (services.mfa.clone(), tenant.clone(), barrier.clone());
                async move {
                    barrier.wait().await;
                    mfa.confirm_totp(&tenant, id, &code, None).await.is_ok()
                }
            });
            let open = tokio::spawn({
                let (links, tenant, barrier) = (links.clone(), tenant.clone(), barrier);
                async move {
                    barrier.wait().await;
                    links.confirm(Some(&tenant), &token, None, None).await.map(|(_, o)| o)
                }
            });
            let (enabled, outcome) = (enable.await.unwrap(), open.await.unwrap().unwrap());
            let on = services.mfa.status(&tenant, id).await.unwrap().totp_enabled;
            assert_eq!(on, enabled, "vòng {round}");
            if on {
                assert!(matches!(outcome, LoginOutcome::MfaRequired { .. }), "vòng {round}");
            }
        }
    })
    .await
    .unwrap();
}

/// Thêm passkey (yếu tố thứ hai của role đòi MFA) đồng thời với link nhận tài khoản chưa xác minh: hoặc
/// passkey vào trước và link bị từ chối, passkey còn; hoặc link nhận trước và việc thêm passkey thất bại.
/// Không bao giờ link mở phiên mà passkey vẫn còn, hay passkey vừa thêm bị gỡ âm thầm.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn them_passkey_dong_thoi_voi_link_nhan_tai_khoan() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let links = Arc::new(links(&services, true));
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: true,
            name: "treasurer".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&services.tenant, Actor::system(), role).await.unwrap();
        for round in 0..8u8 {
            let email = format!("user{round}@example.com");
            let (id, token) = fresh_with_link(&services, &links, &email).await;
            let tenant = services.tenant.clone();
            services
                .roles
                .set_user_roles(&tenant, Actor::system(), id, vec![role.id])
                .await
                .unwrap();
            let mut device = crate::passkey::testing::SoftAuthenticator::new(round + 1);
            let ceremony =
                services.passkeys.start_registration(&tenant, id, PASSWORD).await.unwrap();
            let credential = device.register(&ceremony.options);
            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            let add = tokio::spawn({
                let (passkeys, tenant, barrier) =
                    (services.passkeys.clone(), tenant.clone(), barrier.clone());
                async move {
                    barrier.wait().await;
                    passkeys
                        .finish_registration(&tenant, id, ceremony.id, "Laptop", &credential)
                        .await
                        .is_ok()
                }
            });
            let open = tokio::spawn({
                let (links, tenant, barrier) = (links.clone(), tenant.clone(), barrier);
                async move {
                    barrier.wait().await;
                    links.confirm(Some(&tenant), &token, None, None).await.map(|(_, o)| o)
                }
            });
            let (added, opened) = (add.await.unwrap(), open.await.unwrap());
            let transaction = tenant.db().begin_write().await.unwrap();
            let present = crate::passkey::any_in(&transaction, id).await.unwrap();
            transaction.rollback().await.unwrap();
            assert_eq!(present, added, "vòng {round}");
            if present {
                let code = opened.err().map(|error| error.code().to_owned());
                assert_eq!(code.as_deref(), Some("auth.login_link_passkey_required"));
            } else {
                assert!(matches!(opened.unwrap(), LoginOutcome::Tokens(_)), "vòng {round}");
            }
        }
    })
    .await
    .unwrap();
}

/// Link đăng nhập đã gửi tới địa chỉ cũ hết dùng được khi email đổi (như mail đặt lại mật khẩu): người còn giữ
/// hộp thư cũ không mở phiên được nữa.
#[tokio::test]
async fn doi_email_thi_link_gui_dia_chi_cu_het_dung() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        let links = links(&services, true);
        links
            .request(
                tenant,
                "ada@example.com",
                Realm::Staff,
                false,
                Language::En,
                Default::default(),
            )
            .await
            .unwrap();
        send(&services, &links).await;
        let old_link = last_token(&services);
        let verifications = &services.verifications;
        verifications
            .change_email(tenant, id, PASSWORD, "ada@new.example", Language::En)
            .await
            .unwrap();
        let verification = last_token(&services);
        let holder = crate::testing::signed_in(&services, id).await;
        verifications
            .confirm(Some(tenant), &verification, Language::En, Some(&holder))
            .await
            .unwrap();
        let stale = links.confirm(Some(tenant), &old_link, None, None).await.unwrap_err();
        assert_eq!(stale.code(), "auth.login_link_invalid");
    })
    .await
    .unwrap();
}

/// Hash mật khẩu hiện tại của `user`.
async fn password_hash(services: &Services, user: uuid::Uuid) -> Option<String> {
    use crate::user::entity::UserRow;
    use autoxide_kernel::db::Queries as _;
    let read = services.tenant.db().read_latest();
    let row = read.find::<UserRow>().filter(UserRow::ID.eq(user)).one().await.unwrap().unwrap();
    row.password_hash
}

/// Link đã tiêu (transaction trước) mà mật khẩu đổi chen vào trước khi mở phiên: không mở phiên — lần đổi đã thu hồi
/// mọi phiên và link đang chờ, phiên mở sau đó không được sống sót. Mật khẩu chưa đổi thì mở như thường.
#[tokio::test]
async fn doi_mat_khau_chen_giua_tieu_link_va_mo_phien_thi_khong_mo_phien() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        let seen = password_hash(&services, id).await;
        assert!(seen.is_some());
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
        let stale = services.sessions.login_with_link(tenant, id, seen, None).await;
        assert_eq!(stale.unwrap_err().code(), "auth.invalid_credentials");
        let current = password_hash(&services, id).await;
        let fresh = services.sessions.login_with_link(tenant, id, current, None).await.unwrap();
        assert!(matches!(fresh, LoginOutcome::Tokens(_)));
        // Tài khoản không có mật khẩu: "không có" cũng là trạng thái được chốt.
        let wrong = services.sessions.login_with_link(tenant, id, None, None).await;
        assert_eq!(wrong.unwrap_err().code(), "auth.invalid_credentials");
    })
    .await
    .unwrap();
}

/// Như trên, với tài khoản bật TOTP: mật khẩu đổi sau khi link được tiêu thì không mở lượt chờ mã (bước nhập mã sau đó
/// chỉ còn kiểm lượt chờ).
#[tokio::test]
async fn doi_mat_khau_chen_giua_tieu_link_va_mo_luot_cho_ma_thi_khong_mo() {
    TestDatabase::run(async |test| {
        let services = services(test).await;
        let tenant = &services.tenant;
        let id = ada(&services).await;
        enable_totp(&services, id).await;
        let seen = password_hash(&services, id).await;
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
        let stale = services.sessions.login_with_link(tenant, id, seen, None).await;
        assert_eq!(stale.unwrap_err().code(), "auth.invalid_credentials");
        let current = password_hash(&services, id).await;
        let fresh = services.sessions.login_with_link(tenant, id, current, None).await.unwrap();
        assert!(matches!(fresh, LoginOutcome::MfaRequired { .. }));
    })
    .await
    .unwrap();
}
