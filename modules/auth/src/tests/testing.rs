//! Đồ dùng chung cho test trong crate này.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
/// Bên gửi mail giả dùng chung (testkit).
pub use autoxide_testkit::FakeMailer;

use std::sync::Arc;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestApp, TestDatabase};

/// Kết nối tới database trống của test và áp dụng mọi migration của module.
pub async fn database(test: &TestDatabase) -> Database {
    connect_to(test.url()).await
}

/// Như [`database`], tới `url` (vd URL của bài test kèm tham số kết nối).
pub async fn connect_to(url: &str) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    // Bảng của kernel (`kernel_secrets`: khoá gốc mã hoá secret TOTP).
    autoxide_kernel::unstable::module::Modules::new(Vec::new())
        .unwrap()
        .migrator()
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    Migrator::new(vec![ModuleMigrations::new("auth", super::migration::all())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    database
}

/// Manifest của module, cho `JobContext::declared_by`: job của test chỉ nhận lý do xuyên khách module khai, như lúc
/// chạy thật.
pub fn manifest() -> autoxide_kernel::module::Manifest {
    use autoxide_kernel::module::Module as _;
    crate::AuthModule::default().manifest()
}

/// Khoá ký access token cố định của test (`AUTOXIDE_AUTH_TOKEN_SECRET`).
pub const TOKEN_SECRET: &str = "test-key-test-key-test-key-test-key";
/// Passkey của test: tên miền và origin (`AUTOXIDE_AUTH_PASSKEY_RP_ID`, `…_ORIGINS`).
pub const PASSKEY_RP_ID: &str = "example.com";
pub const PASSKEY_ORIGIN: &str = "https://example.com";

/// Mọi service của module trên database của test, với khoá ký cố định.
pub struct Services {
    pub users: Arc<crate::user::UserService>,
    pub sessions: Arc<crate::session::SessionService>,
    pub roles: Arc<crate::role::RoleService>,
    pub api_keys: Arc<crate::api_key::ApiKeyService>,
    pub mfa: Arc<crate::mfa::MfaService>,
    pub resets: Arc<crate::reset::PasswordResets>,
    pub verifications: Arc<crate::verify::EmailVerifications>,
    pub passkeys: Arc<crate::passkey::PasskeyService>,
    pub reauth: Arc<crate::reauth::Reauthentication>,
    pub mails: Arc<FakeMailer>,
    pub database: Database,
    /// Khách mặc định trên database của test.
    pub tenant: TenantContext,
    pub personal_data: autoxide_kernel::unstable::privacy::PersonalDataExport,
}

pub async fn services(test: &TestDatabase) -> Services {
    let database = database(test).await;
    // CỐ Ý TẮT MFA BẮT BUỘC của role `admin` ở khách mặc định (m0011 bật `requires_mfa`), để test cũ không xét MFA vẫn
    // cho quản trị viên đăng nhập bằng mật khẩu nhiều lần (mã TOTP không dùng lại được trong 30 giây) — điều phối chấp
    // nhận 16/12/2026. Test xét quyền admin / MFA KHÔNG dựa vào khách mặc định của đồ này: `admin_mfa_tests` dùng khách
    // mới (role `admin` gieo đòi MFA) và database chỉ chạy migration; `holders_tests::mfa_policy` tự dựng role.
    admin_without_mfa(&TenantContext::default_on(database.clone())).await;
    // Một khách (khách mặc định) trên database của test: token mang khách tra qua sổ này.
    let tenants = autoxide_testkit::tenant_directory(&database, &manifest());
    let outbox = autoxide_kernel::event::Outbox::standalone("auth", crate::events::all());
    let users = Arc::new(
        crate::user::UserService::new(crate::password::Passwords::new(), outbox.clone())
            .with_tenants(tenants.clone()),
    );
    let tokens = crate::token::AccessTokens::new(
        TOKEN_SECRET.as_bytes().to_vec(),
        std::time::Duration::from_secs(900),
    );
    let mfa = Arc::new(crate::mfa::MfaService::new(
        autoxide_kernel::secret::SecretKey::new(database.clone(), None),
        "Autoxide".to_owned(),
        outbox.clone(),
    ));
    let sessions = Arc::new(
        crate::session::SessionService::new(
            users.clone(),
            tokens,
            std::time::Duration::from_secs(30 * 24 * 60 * 60),
            crate::session::LoginThrottle::new(5, std::time::Duration::from_secs(15 * 60)).unwrap(),
            mfa.clone(),
            outbox.clone(),
            tenants.clone(),
        )
        .unwrap(),
    );
    let catalog = autoxide_kernel::unstable::access::PermissionCatalog::new(vec![
        ("auth", crate::permissions::all()),
        (
            "notes",
            vec![
                autoxide_kernel::access::Permission::new("notes.write", "Write notes."),
                // Permission theo nút, cho test độ sâu của role.
                autoxide_kernel::access::ScopedPermission::new("notes.read", "Read notes.")
                    .permission(),
            ],
        ),
    ])
    .unwrap();
    let roles = Arc::new(crate::role::RoleService::new(catalog, outbox.clone()));
    let mails = Arc::new(FakeMailer::default());
    let translations = autoxide_kernel::i18n::Translations::new(vec![(
        "auth",
        vec![("vi", include_str!("../../locales/vi.json"))],
    )])
    .unwrap();

    let verifications = Arc::new(crate::verify::EmailVerifications {
        users: users.clone(),
        sessions: sessions.clone(),
        mailer: mails.clone(),
        translations: translations.clone(),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        links: Default::default(),
        url: None,
        report_url: None,
        tenants: tenants.clone(),
    });
    let passkey_config = crate::config::PasskeyConfig {
        rp_id: PASSKEY_RP_ID.to_owned(),
        origins: vec![PASSKEY_ORIGIN.to_owned()],
    };
    let passkeys = Arc::new(
        crate::passkey::PasskeyService::new(
            users.clone(),
            sessions.clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            Some(&passkey_config),
        )
        .unwrap(),
    );
    let api_keys = Arc::new(crate::api_key::ApiKeyService::new(
        roles.clone(),
        sessions.clone(),
        outbox,
        mfa.clone(),
        passkeys.clone(),
    ));
    let resets = Arc::new(crate::reset::PasswordResets {
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        users: users.clone(),
        mailer: mails.clone(),
        translations: translations.clone(),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        links: Default::default(),
        url: None,
        tenants: tenants.clone(),
        forms: Default::default(),
    });
    let personal_data = autoxide_kernel::unstable::privacy::PersonalDataExport::default();
    personal_data
        .register(
            "auth",
            Arc::new(crate::privacy::AuthPersonalData {
                users: users.clone(),
                roles: roles.clone(),
                sessions: sessions.clone(),
                api_keys: api_keys.clone(),
                passkeys: passkeys.clone(),
                mfa: mfa.clone(),
            }),
        )
        .unwrap();
    let reauth = Arc::new(crate::reauth::Reauthentication {
        sessions: sessions.clone(),
        mfa: mfa.clone(),
        passkeys: passkeys.clone(),
        mailer: mails.clone(),
        translations: translations.clone(),
        ttl: Duration::from_mins(10),
    });
    Services {
        reauth,
        personal_data,
        passkeys,
        users,
        sessions,
        roles,
        api_keys,
        mfa,
        resets,
        verifications,
        mails,
        tenant: TenantContext::default_on(database.clone()),
        database,
    }
}

/// Passkey thử của `user` (ghi thẳng: nghi thức WebAuthn không cần cho việc gỡ); trả id.
pub async fn passkey(tenant: &TenantContext, user: uuid::Uuid) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(crate::passkey::entity::PasskeyRow {
            id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            user_id: user,
            credential_id: id.as_bytes().to_vec(),
            user_handle: user.as_bytes().to_vec(),
            static_state: Vec::new(),
            dynamic_state: Vec::new(),
            name: "key".to_owned(),
            created_at: Timestamp::now(),
            last_used_at: None,
            aaguid: None,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    id
}

/// TOTP đã xác nhận của `user` ghi thẳng (lệnh tắt của quản trị viên không cần secret thật).
pub async fn confirmed_totp(tenant: &TenantContext, user: uuid::Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    write
        .insert(crate::mfa::entity::TotpRow {
            id: uuid::Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            user_id: user,
            secret: "secret".to_owned(),
            confirmed_at: Some(Timestamp::now()),
            last_used_step: None,
            created_at: Timestamp::now(),
            failed_attempts: 0,
            locked_until: None,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Trao role `admin` (mọi permission) cho người dùng `user_id` của khách `tenant`.
pub async fn grant_admin(tenant: &TenantContext, user_id: uuid::Uuid) {
    let transaction = tenant.db().begin_write().await.unwrap();
    crate::role::grant_admin(&transaction, tenant, user_id).await.unwrap();
    transaction.commit().await.unwrap();
}

/// Tắt `requires_mfa` của role `admin` ở khách `tenant` — cho test KHÔNG xét MFA mà quản trị viên đăng nhập bằng mật
/// khẩu (mã TOTP không dùng lại được trong cùng 30 giây, nên test đăng nhập nhiều lần không đi qua bước MFA được). Đây
/// là cấu hình khách tự chọn được (`PATCH /api/v1/auth/roles/{id}` của role `admin`); hành vi mặc định (admin đòi MFA)
/// kiểm ở `admin_mfa_tests`.
pub async fn admin_without_mfa(tenant: &TenantContext) {
    use crate::role::entity::RoleRow;
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RoleRow>()
        .set(RoleRow::REQUIRES_MFA, false)
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Thêm liên kết đăng nhập ngoài `external` (nhà cung cấp `provider_id`) cho người dùng `user_id`.
pub async fn link_identity(
    tenant: &TenantContext,
    user_id: uuid::Uuid,
    provider_id: uuid::Uuid,
    external: &crate::oidc::identity::External,
) -> Result<crate::oidc::identity::Identity, autoxide_kernel::error::Error> {
    let transaction = tenant.db().begin_write().await?;
    let linked =
        crate::oidc::identity::insert(&transaction, tenant, user_id, provider_id, external, true)
            .await?;
    transaction.commit().await?;
    Ok(linked)
}

/// Token (chuỗi base64url 43 ký tự) trong mail cuối cùng đã gửi.
/// Xin đặt lại mật khẩu cho `email` rồi chạy job gửi mail ngay, như worker.
pub async fn request_reset(
    services: &Services,
    email: &str,
    language: autoxide_kernel::i18n::Language,
) {
    let tenant = &services.tenant;
    let proof = Default::default();
    services.resets.request(tenant, email, Default::default(), language, proof).await.unwrap();
    send_resets(services).await;
}

/// Payload của các job loại `kind` đang chờ, theo thứ tự xếp hàng; đánh dấu chúng là xong.
pub async fn take_jobs(services: &Services, kind: &str) -> Vec<String> {
    let mut payloads = Vec::new();
    for (id, payload) in pending_jobs(services, kind).await {
        payloads.push(payload);
        finish_job(services, id).await;
    }
    payloads
}

/// Chạy mọi job gửi mail đặt lại mật khẩu đang chờ, theo thứ tự xếp hàng.
pub async fn send_resets(services: &Services) {
    for (id, payload) in pending_jobs(services, crate::reset::SEND_RESET).await {
        let job: crate::reset::ResetJob = serde_json::from_str(&payload).unwrap();
        services.resets.send(&services.tenant, &job).await.unwrap();
        finish_job(services, id).await;
    }
}

// Job loại `kind` chưa xong (id, payload), theo thứ tự xếp hàng.
async fn pending_jobs(services: &Services, kind: &str) -> Vec<(uuid::Uuid, String)> {
    autoxide_testkit::all_tenants(&services.database)
        .read_latest()
        .sql(
            "SELECT id, payload FROM auth_jobs WHERE kind = :kind AND completed_at IS NULL \
             ORDER BY id",
        )
        .bind("kind", kind.to_owned())
        .all()
        .await
        .unwrap()
}

async fn finish_job(services: &Services, id: uuid::Uuid) {
    let tx = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
    tx.sql("UPDATE auth_jobs SET completed_at = :now WHERE id = :id")
        .bind("now", Timestamp::now())
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

pub fn last_token(services: &Services) -> String {
    let sent = services.mails.sent();
    let text = &sent.last().unwrap().text;
    text.split_whitespace()
        .find(|word| {
            word.len() == 43
                && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .unwrap()
        .to_owned()
}

/// Service phiên đăng nhập kèm service người dùng dùng chung database.
pub async fn sessions(
    test: &TestDatabase,
) -> (Arc<crate::session::SessionService>, Arc<crate::user::UserService>, TenantContext) {
    let services = services(test).await;
    (services.sessions, services.users, services.tenant)
}

/// Các event đã ghi vào `auth_events`, theo thứ tự: (tên, người dùng gây ra,
/// subject, payload).
pub async fn recorded_events(
    database: &Database,
) -> Vec<(String, Option<uuid::Uuid>, Option<String>, String)> {
    autoxide_testkit::all_tenants(database)
        .read()
        .sql("SELECT name, actor_user_id, subject, payload FROM auth_events ORDER BY id")
        .all()
        .await
        .unwrap()
}

/// Chạy một câu ghi viết tay trên mọi khách (đẩy thời gian của dòng về quá khứ, đổi dòng cho đúng tình huống test).
pub async fn write_sql(database: &Database, sql: &str) {
    let tx = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    tx.sql(sql).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Đặt `created_at` (và `expires_at` nếu có) của mọi token trong `auth_tokens`: cho thời gian trôi qua.
pub async fn set_token_times(database: &Database, created: Timestamp, expires: Option<Timestamp>) {
    let tx = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    let statement = match expires {
        Some(expires) => tx
            .sql("UPDATE auth_tokens SET created_at = :created, expires_at = :expires")
            .bind("expires", expires),
        None => tx.sql("UPDATE auth_tokens SET created_at = :created"),
    };
    statement.bind("created", created).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Đặt mốc bắt đầu cửa sổ đếm của mọi dòng `auth_throttle` (`Throttle` của kernel): cho thời gian trôi qua.
pub async fn set_throttle_window(database: &Database, started: Timestamp) {
    let tx = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    tx.sql("UPDATE auth_throttle SET window_started_at = :started")
        .bind("started", started)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Đặt `expires_at` của mọi token trong `auth_tokens`.
pub async fn set_token_expiry(database: &Database, expires: Timestamp) {
    let tx = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    tx.sql("UPDATE auth_tokens SET expires_at = :expires")
        .bind("expires", expires)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Số dòng của bảng `table`, mọi khách.
pub async fn count_rows(database: &Database, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) AS n FROM {table}");
    let rows: Vec<(i64,)> =
        autoxide_testkit::all_tenants(database).read().sql(&sql).all().await.unwrap();
    rows[0].0
}

/// Người dùng `user_id` đang đăng nhập (một phiên mới, còn sống): người mở link xác minh là chính chủ tài khoản.
pub async fn signed_in(
    services: &Services,
    user_id: uuid::Uuid,
) -> autoxide_kernel::access::Principal {
    let tokens =
        services.sessions.open_session(&services.tenant, user_id, "password", None).await.unwrap();
    autoxide_kernel::access::Principal::with_grants(user_id, [])
        .in_tenant(services.tenant.id())
        .with_session(tokens.session_id)
}

/// Service số điện thoại trên database của `services`; `sms`: bên gửi SMS (`None`: máy chủ không gửi được SMS).
pub fn phone_service(
    services: &Services,
    sms: Option<Arc<dyn autoxide_kernel::unstable::sms::SmsSender>>,
    country: Option<&str>,
) -> crate::phone::PhoneService {
    crate::phone::PhoneService {
        users: services.users.clone(),
        sms: autoxide_kernel::module::Later::ready(sms),
        secrets: autoxide_kernel::secret::SecretKey::new(services.database.clone(), None),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        translations: autoxide_kernel::i18n::Translations::new(vec![(
            "auth",
            vec![("vi", include_str!("../../locales/vi.json"))],
        )])
        .unwrap(),
        country: country.map(str::to_owned),
        tenants: autoxide_testkit::tenant_directory(&services.database, &manifest()),
        server_per_number: 10,
        tenant_per_hour: 200,
    }
}

/// Service xác thực danh tính trên database của `services`.
pub fn identity_service(
    services: &Services,
) -> crate::identity_verification::IdentityVerificationService {
    crate::identity_verification::IdentityVerificationService {
        secrets: autoxide_kernel::secret::SecretKey::new(services.database.clone(), None),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
    }
}

const PASSWORD: &str = "correct horse battery staple";

/// Tài khoản `email` ở `tenant`, đăng nhập được bằng [`sign_in`].
pub async fn person(services: &Services, tenant: &TenantContext, email: &str) -> uuid::Uuid {
    let input = crate::user::NewUser {
        email: email.to_owned(),
        name: email.to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(tenant, Actor::system(), input).await.unwrap().id
}

/// Access token của `email` ở khách `slug`.
pub async fn sign_in(app: &TestApp, slug: &str, email: &str) -> String {
    let body = serde_json::json!({"email": email, "password": PASSWORD});
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", slug)
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), 200, "{}", response.json());
    response.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

/// Bản cài có khách nền tảng và hai khách không liên quan: `shop`, `stranger`.
pub struct Installation {
    pub app: TestApp,
    pub platform: TenantContext,
    pub shop: TenantContext,
    /// Token của quản trị viên khách nền tảng.
    pub admin: String,
}

pub async fn installation(test: &TestDatabase) -> (Installation, Services) {
    let services = services(test).await;
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .tenant("shop")
        .tenant("stranger")
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let platform = app.default_tenant();
    let shop = app.tenant("shop").await.unwrap();
    let admin = person(&services, &platform, "boss@platform.example").await;
    let write = platform.db().begin_write().await.unwrap();
    crate::role::grant_admin(&write, &platform, admin).await.unwrap();
    write.commit().await.unwrap();
    admin_without_mfa(&platform).await;
    let admin = sign_in(&app, "default", "boss@platform.example").await;
    (Installation { app, platform, shop, admin }, services)
}
