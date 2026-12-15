//! Thư cảnh báo bảo mật (`security_mail.rs`), với module `auth` thật trong app, trên SQLite và Postgres: mỗi việc (bật /
//! tắt xác thực hai bước, thay mã dự phòng, thêm passkey, tạo API key, liên kết đăng nhập ngoài, dùng lại refresh token)
//! sinh đúng MỘT thư tới đúng chủ tài khoản; thư không mang token, mã, API key; event giao lại không sinh thư thứ hai;
//! gửi thư lỗi không làm hỏng thao tác chính.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app, app_with, bearer, call, call_with};
use crate::mfa::service::tests::code_at;
use crate::passkey::testing::SoftAuthenticator;
use crate::testing::Services;

const STEP: u64 = 30;

/// Giao hết event đang chờ (và job do chúng sinh ra).
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(2).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

async fn ada(services: &Services) -> Uuid {
    services.users.find_by_email(&services.tenant, "ada@example.com").await.unwrap().unwrap().id
}

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

/// Thư tới ada, sau khi bỏ mọi thư cũ.
fn take(services: &Services) -> Vec<Mail> {
    take_for(services, "ada@example.com")
}

/// Thư tới `address`, sau khi bỏ mọi thư cũ.
fn take_for(services: &Services, address: &str) -> Vec<Mail> {
    let mails = services.mails.to(address);
    services.mails.clear();
    mails
}

/// Đúng một thư, có tiêu đề `subject`; trả thư đó.
fn one(mails: &[Mail], subject: &str) -> Mail {
    assert_eq!(mails.len(), 1, "{:#?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
    assert_eq!(mails[0].subject, subject);
    assert!(mails[0].text.contains("If it was NOT you"), "{}", mails[0].text);
    assert!(mails[0].dedupe_key.is_some(), "thư có khoá chống trùng");
    mails[0].clone()
}

/// Bật TOTP cho ada; trả secret.
async fn enable_totp(services: &Services, user: Uuid) -> String {
    let tenant = &services.tenant;
    let setup = services.mfa.start_totp(tenant, user, "ada@example.com").await.unwrap();
    let code = code_at(&setup.secret, unix_now());
    services.mfa.confirm_totp(tenant, user, &code, None).await.unwrap();
    setup.secret
}

#[tokio::test]
async fn bat_thay_ma_du_phong_va_quan_tri_tat_mfa_moi_viec_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        settle(&app).await;
        services.mails.clear();

        let secret = enable_totp(&services, user).await;
        settle(&app).await;
        let mail = one(&take(&services), "Two-step sign-in was turned on");
        assert!(!mail.text.contains(&secret), "không lộ secret TOTP");

        let next = code_at(&secret, unix_now() + STEP);
        let codes = services.mfa.regenerate_recovery_codes(tenant, user, &next).await.unwrap();
        settle(&app).await;
        let mail = one(&take(&services), "New recovery codes were made");
        assert!(!mail.text.contains(&next), "không lộ mã TOTP");
        for code in &codes {
            assert!(!mail.text.contains(code.as_str()), "không lộ mã dự phòng");
        }

        services.mfa.reset(tenant, Actor::system(), user).await.unwrap();
        settle(&app).await;
        one(&take(&services), "An administrator turned off two-step sign-in");
        // Chạy lại bộ phát: không còn gì để gửi.
        settle(&app).await;
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_tat_mfa_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let user = ada(&services).await;
        let secret = enable_totp(&services, user).await;
        settle(&app).await;
        services.mails.clear();

        let code = code_at(&secret, unix_now() + STEP);
        services.mfa.disable_totp(&services.tenant, user, &code).await.unwrap();
        settle(&app).await;
        let mail = one(&take(&services), "Two-step sign-in was turned off");
        assert!(!mail.text.contains(&code));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn them_passkey_mot_thu_ten_tren_mot_dong() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        settle(&app).await;
        services.mails.clear();

        let mut device = SoftAuthenticator::new(7);
        let ceremony = services.passkeys.start_registration(tenant, user, PASSWORD).await.unwrap();
        let credential = device.register(&ceremony.options);
        // Tên dài hơn trần trong thư (60 ký tự): bị cắt.
        let name = format!("Phone {}", "x".repeat(80));
        services
            .passkeys
            .finish_registration(tenant, user, ceremony.id, &name, &credential)
            .await
            .unwrap();
        settle(&app).await;
        let mail = one(&take(&services), "A passkey was added to your account");
        let clipped: String = name.chars().take(60).collect();
        assert!(mail.text.contains(&format!("\"{clipped}\"")), "{}", mail.text);
        assert!(!mail.text.contains(&name), "tên bị cắt");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tao_api_key_mot_thu_khong_lo_key() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let boss = crate::user::NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let tenant = &services.tenant;
        services.users.create_with_roles(tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        settle(&app).await;
        services.mails.clear();

        let body = json!({"name": "deploy", "current_password": PASSWORD, "permissions": ["auth.users.read"]});
        let (status, _, created) =
            call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        settle(&app).await;
        assert!(services.mails.to("ada@example.com").is_empty(), "không gửi người khác");
        let mail = one(&take_for(&services, "boss@example.com"), "An API key was created for your account");
        assert_eq!(mail.to, "boss@example.com");
        let key = created["data"]["key"].as_str().unwrap();
        let prefix = created["data"]["prefix"].as_str().unwrap();
        assert!(mail.text.contains("\"deploy\""), "{}", mail.text);
        assert!(!mail.text.contains(key), "không lộ API key");
        assert!(!mail.text.contains(prefix), "không lộ cả phần đầu của key");
        assert!(!mail.text.contains(PASSWORD));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_lai_refresh_token_mot_thu_moi_phien_du_phat_lai_nhieu_lan() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let headers = [("user-agent", "Firefox on Linux"), ("cf-ipcountry", "VN")];
        let body = json!({"email": "ada@example.com", "password": PASSWORD});
        let (status, _, login) = call_with(&app, "POST", "/login", &headers, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{login}");
        let first = login["data"]["refresh_token"].as_str().unwrap().to_owned();
        let refresh = json!({"refresh_token": first});
        let (status, _, rotated) =
            call(&app, "POST", "/refresh", None, Some(refresh.clone())).await;
        assert_eq!(status, StatusCode::OK, "{rotated}");
        settle(&app).await;
        services.mails.clear();

        // Kẻ trộm phát lại token cũ ba lần: mỗi lần một event, nhưng chỉ một thư.
        for _ in 0..3 {
            let (status, _, reused) =
                call(&app, "POST", "/refresh", None, Some(refresh.clone())).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{reused}");
            settle(&app).await;
        }
        let mail = one(&take(&services), "A session of your account was ended for safety");
        assert!(mail.text.contains("Country where the session was opened: VN."), "{}", mail.text);
        assert!(!mail.text.contains("Firefox"), "không đưa User-Agent do client tự khai vào thư");
        assert!(!mail.text.contains(&first), "không lộ refresh token");
        let newest = rotated["data"]["refresh_token"].as_str().unwrap();
        assert!(!mail.text.contains(newest));
    })
    .await
    .unwrap();
}

/// Ghi `event` của `auth` cho ada như service ghi (cùng outbox, cùng transaction), rồi giao.
async fn record<E: autoxide_kernel::event::Event>(app: &TestApp, services: &Services, event: &E) {
    let tenant = &services.tenant;
    let user = ada(services).await;
    let outbox = Outbox::standalone("auth", crate::events::all());
    let transaction = tenant.db().begin_write().await.unwrap();
    let subject = crate::events::user_subject(user);
    outbox.record(&transaction, tenant, Actor::user(user), subject, event).await.unwrap();
    transaction.commit().await.unwrap();
    settle(app).await;
}

fn linked(reason: &str) -> crate::events::IdentityLinked {
    crate::events::IdentityLinked {
        after: crate::events::LinkedIdentity {
            identity_id: Uuid::now_v7(),
            provider_id: Uuid::now_v7(),
            provider: "google".to_owned(),
            reason: reason.to_owned(),
        },
    }
}

#[tokio::test]
async fn lien_ket_dang_nhap_ngoai_mot_thu_tru_luc_tu_dang_ky() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();

        record(&app, &services, &linked("verified_email")).await;
        one(&take(&services), "A sign-in with google was linked to your account");
        record(&app, &services, &linked("user")).await;
        one(&take(&services), "A sign-in with google was linked to your account");
        // Tài khoản vừa tạo bằng chính lần đăng nhập này: không có chủ cũ nào cần báo.
        record(&app, &services, &linked("signup")).await;
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn event_giao_lai_khong_sinh_thu_thu_hai() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let handler = crate::security_mail::SecurityMail {
            users: services.users.clone(),
            mailer: services.mails.clone(),
            translations: services.verifications.translations.clone(),
        };
        let event = Delivered::new(
            services.tenant.clone(),
            "auth",
            "auth.recovery_codes_replaced",
            json!({}),
        )
        .actor(Actor::user(user))
        .subject(crate::events::user_subject(user));
        services.mails.clear();
        handler.handle(&event).await.unwrap();
        handler.handle(&event).await.unwrap();
        assert_eq!(services.mails.calls(), 2, "bên nhận gửi lại với cùng khoá");
        assert_eq!(take(&services).len(), 1, "mail bỏ thư thứ hai cùng khoá");
    })
    .await
    .unwrap();
}

/// Bên gửi thư luôn lỗi.
struct BrokenMailer;

#[autoxide_kernel::async_trait]
impl Mailer for BrokenMailer {
    async fn send(&self, _: &TenantContext, _: Mail) -> Result<(), Error> {
        Err(Error::internal("the mail server is down"))
    }
}

#[tokio::test]
async fn gui_thu_loi_khong_lam_hong_thao_tac_chinh() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let broken: Arc<dyn Mailer> = Arc::new(BrokenMailer);
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .provide::<dyn Mailer>(broken)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ada = crate::user::NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let tenant = &services.tenant;
        services.users.create_with_roles(tenant, Actor::system(), ada, true).await.unwrap();
        let session = bearer(&app, "ada@example.com", PASSWORD).await;
        let body = json!({"name": "deploy", "current_password": PASSWORD, "permissions": ["auth.users.read"]});
        let (status, _, created) =
            call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        // Bộ phát chạy, thư lỗi (sẽ thử lại sau), key vẫn còn và dùng được.
        settle(&app).await;
        let key = format!("Bearer {}", created["data"]["key"].as_str().unwrap());
        let (status, _, me) = call(&app, "GET", "/me", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        let value: Value = me["data"]["email"].clone();
        assert_eq!(value, "ada@example.com");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn key_cua_tai_khoan_dich_vu_bao_nguoi_tao() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let boss = crate::user::NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let body = json!({"name": "sync"});
        let (status, _, made) =
            call(&app, "POST", "/service-accounts", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let worker = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "worker".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
        };
        let worker = services.roles.create(tenant, Actor::system(), worker).await.unwrap().id;
        let memberships =
            json!({"memberships": [{"org_id": tenant.id().as_uuid(), "role_ids": [worker]}]});
        let path = format!("/users/{id}/memberships");
        let (status, _, saved) = call(&app, "PUT", &path, Some(&session), Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        settle(&app).await;
        services.mails.clear();

        let keys = format!("/service-accounts/{id}/api-keys");
        let body = json!({"name": "prod", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, created) = call(&app, "POST", &keys, Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        settle(&app).await;
        assert_eq!(services.mails.sent().len(), 1, "đúng một thư");
        let mail = one(
            &take_for(&services, "boss@example.com"),
            "You created an API key for a service account",
        );
        assert!(mail.text.contains("\"sync\""), "{}", mail.text);
        assert!(!mail.text.contains(created["data"]["key"].as_str().unwrap()));
    })
    .await
    .unwrap();
}

/// Đăng nhập `email` rồi phát lại refresh token đã dùng của phiên đó.
async fn replay_refresh(app: &TestApp, email: &str, password: &str, agent: &str) {
    let headers = [("user-agent", agent)];
    let body = json!({"email": email, "password": password});
    let (status, _, login) = call_with(app, "POST", "/login", &headers, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    let refresh = json!({"refresh_token": login["data"]["refresh_token"].as_str().unwrap()});
    let (status, _, _) = call(app, "POST", "/refresh", None, Some(refresh.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(app, "POST", "/refresh", None, Some(refresh)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Đặt mọi event `name` của khách về CÙNG một mốc trước khi giao: khoá chống trùng theo giờ của thư lấy giờ từ
/// `occurred_at`, nên test "một thư mỗi giờ" không đỏ khi các event rơi hai bên mốc xx:00.
pub(crate) async fn pin_event_time(tenant: &TenantContext, name: &str) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .sql("UPDATE auth_events SET occurred_at = :at WHERE tenant_id = :tenant AND name = :name")
        .bind("at", Timestamp::now())
        .bind("name", name.to_owned())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn nhieu_phien_dung_lai_token_toi_da_mot_thu_moi_gio() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        settle(&app).await;
        services.mails.clear();
        for agent in ["one", "two", "three"] {
            replay_refresh(&app, "ada@example.com", PASSWORD, agent).await;
        }
        // Ghi đủ ba event rồi mới giao, cùng một mốc giờ.
        pin_event_time(&services.tenant, "auth.refresh_token_reused").await;
        settle(&app).await;
        one(&take(&services), "A session of your account was ended for safety");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_tu_dang_ky_chua_xac_minh_khong_nhan_thu_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, services) = app_with(test, true).await;
        let password = "another good password";
        let body = json!({"email": "victim@example.com", "name": "Someone", "password": password});
        let (status, _, answer) = call(&app, "POST", "/registrations", None, Some(body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        settle(&app).await;
        services.mails.clear();

        // Kẻ đăng ký bằng địa chỉ người khác không dùng được cảnh báo để bắn thư (kèm chữ tự chọn) tới đó.
        replay_refresh(&app, "victim@example.com", password, "Verify at https://evil.example")
            .await;
        settle(&app).await;
        assert!(take_for(&services, "victim@example.com").is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_totp_dang_bat_do_khong_gui_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        // Bắt đầu cài TOTP nhưng chưa xác nhận mã: MFA chưa từng bật.
        services.mfa.start_totp(tenant, user, "ada@example.com").await.unwrap();
        settle(&app).await;
        services.mails.clear();
        services.mfa.reset(tenant, Actor::system(), user).await.unwrap();
        settle(&app).await;
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_moi_cua_vao_khong_gui_thu_tat_mfa() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = &services.tenant;
        let user = ada(&services).await;
        enable_totp(&services, user).await;
        settle(&app).await;
        services.mails.clear();
        // Như khi chủ hộp thư nhận lại tài khoản: gỡ cả TOTP; luồng đó có thư riêng.
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .lock_out_keeping_in(tenant, &transaction, Actor::system(), user, false)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        settle(&app).await;
        assert!(take(&services).is_empty());
        // Audit vẫn thấy: event ghi, mang `locked_out`.
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let rows: Vec<(String,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.mfa_disabled'")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let payload: Value = serde_json::from_str(&rows[0].0).unwrap();
        assert_eq!(payload["after"]["locked_out"], true);
    })
    .await
    .unwrap();
}

/// Số event `auth.mfa_disabled` đã ghi trong khách mặc định.
async fn mfa_disabled_events(services: &Services) -> usize {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = services
        .tenant
        .db()
        .read_latest()
        .sql(
            "SELECT name FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.mfa_disabled'",
        )
        .all()
        .await
        .unwrap();
    rows.len()
}

/// Quản trị viên tắt MFA đúng lúc người dùng xác nhận mã đầu: TOTP đã xác nhận bị gỡ thì luôn có event (và thư);
/// xác nhận thua thì không có event giả. Chạy nhiều lượt cho các thứ tự khác nhau.
#[tokio::test]
async fn quan_tri_tat_mfa_dong_thoi_voi_xac_nhan_khong_mat_khong_gia_event() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let user = ada(&services).await;
        for round in 0..5_u64 {
            let before = mfa_disabled_events(&services).await;
            let setup = services.mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
            // Mỗi lượt `start_totp` sinh secret mới: mã của bước hiện tại dùng được mỗi lượt.
            let code = code_at(&setup.secret, unix_now());
            let (mfa_a, mfa_b) = (services.mfa.clone(), services.mfa.clone());
            let (tenant_a, tenant_b) = (tenant.clone(), tenant.clone());
            let confirm = tokio::spawn(async move {
                mfa_a.confirm_totp(&tenant_a, user, &code, None).await.is_ok()
            });
            let reset =
                tokio::spawn(async move { mfa_b.reset(&tenant_b, Actor::system(), user).await });
            let confirmed = confirm.await.unwrap();
            reset.await.unwrap().unwrap();
            let enabled = services.mfa.status(&tenant, user).await.unwrap().totp_enabled;
            let recorded = mfa_disabled_events(&services).await - before;
            // Xác nhận thắng mà TOTP không còn: lần tắt đến sau, phải có đúng một event. Xác nhận thua (hay TOTP còn):
            // không có gì bị tắt, không event.
            let expected = usize::from(confirmed && !enabled);
            assert_eq!(recorded, expected, "lượt {round}: confirmed={confirmed} enabled={enabled}");
        }
    })
    .await
    .unwrap();
}

/// Quản trị viên tắt MFA trong lúc người dùng đang cài lại TOTP (chưa xác nhận lần nào): MFA chưa từng bật, nên không
/// bao giờ có event (thư) "đã tắt" — kể cả khi lần cài chen giữa hai câu xoá.
#[tokio::test]
async fn quan_tri_tat_mfa_dong_thoi_voi_cai_dat_khong_sinh_event_gia() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let user = ada(&services).await;
        for _ in 0..10 {
            services.mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
            let (mfa_a, mfa_b) = (services.mfa.clone(), services.mfa.clone());
            let (tenant_a, tenant_b) = (tenant.clone(), tenant.clone());
            let start = tokio::spawn(async move {
                mfa_a.start_totp(&tenant_a, user, "ada@example.com").await.map(|_| ())
            });
            let reset =
                tokio::spawn(async move { mfa_b.reset(&tenant_b, Actor::system(), user).await });
            start.await.unwrap().unwrap();
            reset.await.unwrap().unwrap();
        }
        assert_eq!(mfa_disabled_events(&services).await, 0);
    })
    .await
    .unwrap();
}

/// Số event `auth.revoked_refresh_token_used` đã ghi trong khách mặc định.
async fn revoked_events(services: &Services) -> usize {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = services
        .tenant
        .db()
        .read_latest()
        .sql(
            "SELECT name FROM auth_events WHERE tenant_id = :tenant \
             AND name = 'auth.revoked_refresh_token_used'",
        )
        .all()
        .await
        .unwrap();
    rows.len()
}

mod revoked;
