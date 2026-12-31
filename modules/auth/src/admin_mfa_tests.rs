//! Quản trị viên phải bật MFA (role `admin` dựng sẵn đòi MFA) và cài đặt khách `auth.require_mfa` bắt mọi nhân sự
//! bật MFA — qua REST với module `auth` thật, trên cả SQLite và Postgres. Chưa bật MFA thì vẫn đăng nhập, xem mình,
//! bật MFA, đăng xuất được: không khoá chết khách mới.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, call_with};
use crate::mfa::service::tests::code_at;
use crate::role::RoleInput;
use crate::role::entity::UserRoleRow;
use crate::user::NewUser;

/// Khách mới của test: role `admin` của nó do `AdminRoleSeed` gieo.
const TENANT: &str = "acme";

/// Gọi `method /api/v1/auth{path}` ở khách [`TENANT`], `bearer` (nếu có) làm header `authorization`.
async fn call(
    app: &TestApp,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut headers = vec![("autoxide-tenant", TENANT)];
    if let Some(bearer) = bearer {
        headers.push(("authorization", bearer));
    }
    let (status, _, answer) = call_with(app, method, path, &headers, body).await;
    (status, answer)
}

/// Đăng nhập `email` ở khách [`TENANT`] bằng mật khẩu: dữ liệu của response (`access_token`, `refresh_token`).
async fn login(app: &TestApp, email: &str) -> Value {
    let body = json!({"email": email, "password": PASSWORD});
    let (status, answer) = call(app, "POST", "/login", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

fn bearer(tokens: &Value) -> String {
    format!("Bearer {}", tokens["access_token"].as_str().unwrap())
}

/// Người dùng `email` (mật khẩu [`PASSWORD`]) ở khách `tenant`.
async fn person(
    services: &crate::testing::Services,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    email: &str,
) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: email.to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(tenant, Actor::system(), input).await.unwrap().id
}

/// Bật TOTP cho người cầm `bearer` qua REST (`POST /me/mfa/totp` rồi `/confirm`).
async fn turn_on_totp(app: &TestApp, bearer: &str) {
    let body = json!({"current_password": PASSWORD});
    let (status, setup) = call(app, "POST", "/me/mfa/totp", Some(bearer), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "bật MFA không cần permission: {setup}");
    let secret = setup["data"]["secret"].as_str().unwrap();
    let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
    let body = json!({"code": code_at(secret, now)});
    let (status, on) = call(app, "POST", "/me/mfa/totp/confirm", Some(bearer), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{on}");
}

/// App có khách [`TENANT`] (dùng chung database với khách mặc định).
async fn tenant_app(test: &TestDatabase) -> (TestApp, crate::testing::Services) {
    app_built(test, false, |builder| builder.tenant(TENANT)).await
}

/// Khách mới: role `admin` gieo sẵn đòi MFA. Admin chưa bật MFA gọi endpoint quản trị → 403
/// `mfa_enrollment_required`, nhưng vẫn xem mình (`mfa_required: true`), đăng xuất, tự bật MFA; bật xong → 200.
#[tokio::test]
async fn admin_khach_moi_phai_bat_mfa_truoc_khi_quan_tri() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        let page = PageRequest::first(50, Order::Asc);
        let roles = services.roles.list(&acme, &page).await.unwrap().data;
        let admin = roles.iter().find(|role| role.all_permissions).unwrap();
        assert!(admin.requires_mfa, "role `admin` gieo cho khách mới đòi MFA: {admin:?}");
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;

        let tokens = login(&app, "boss@example.com").await;
        let boss_bearer = bearer(&tokens);
        let (status, refused) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "mfa_enrollment_required", "{refused}");
        let (status, me) = call(&app, "GET", "/me", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["mfa_required"], true, "{me}");
        assert_eq!(me["data"]["permissions"], json!([]), "{me}");

        // Đăng xuất được khi chưa bật MFA.
        let other = login(&app, "boss@example.com").await;
        let body = json!({"refresh_token": other["refresh_token"]});
        let (status, out) = call(&app, "POST", "/logout", None, Some(body)).await;
        assert!(status.is_success(), "{status} {out}");

        turn_on_totp(&app, &boss_bearer).await;
        let (status, listed) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let (_, me) = call(&app, "GET", "/me", Some(&boss_bearer), None).await;
        assert_eq!(me["data"]["mfa_required"], false, "{me}");
    })
    .await
    .unwrap();
}

/// `auth.require_mfa = true`: nhân sự không có MFA bị chặn (403 `mfa_enrollment_required`) dù role của họ không đòi
/// MFA; bật MFA xong dùng lại được. Tắt cài đặt: role không đòi MFA dùng lại được không cần MFA.
#[tokio::test]
async fn cai_dat_bat_mfa_cho_moi_nhan_su() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;
        let boss_bearer = bearer(&login(&app, "boss@example.com").await);
        turn_on_totp(&app, &boss_bearer).await;

        let staff = person(&services, &acme, "staff@example.com").await;
        let reader = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "reader".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let reader = services.roles.create(&acme, Actor::system(), reader).await.unwrap();
        services
            .roles
            .set_user_roles(&acme, Actor::system(), staff, vec![reader.id])
            .await
            .unwrap();
        let staff_bearer = bearer(&login(&app, "staff@example.com").await);
        let (status, listed) = call(&app, "GET", "/users", Some(&staff_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "chưa bật cài đặt: {listed}");

        set_require_mfa(&app, &boss_bearer, "true").await;
        let (status, refused) = call(&app, "GET", "/users", Some(&staff_bearer), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "mfa_enrollment_required", "{refused}");
        let (_, me) = call(&app, "GET", "/me", Some(&staff_bearer), None).await;
        assert_eq!(me["data"]["mfa_required"], true, "{me}");
        // Người đã bật MFA không bị ảnh hưởng.
        let (status, _) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK);

        turn_on_totp(&app, &staff_bearer).await;
        let (status, listed) = call(&app, "GET", "/users", Some(&staff_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        // Tắt lại: người khác chưa bật MFA dùng role không đòi MFA như cũ.
        let late = person(&services, &acme, "late@example.com").await;
        services.roles.set_user_roles(&acme, Actor::system(), late, vec![reader.id]).await.unwrap();
        let late_bearer = bearer(&login(&app, "late@example.com").await);
        let (status, _) = call(&app, "GET", "/users", Some(&late_bearer), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        set_require_mfa(&app, &boss_bearer, "false").await;
        let (status, listed) = call(&app, "GET", "/users", Some(&late_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
    })
    .await
    .unwrap();
}

/// Giá trị lạ của `auth.require_mfa` bị từ chối khi đặt (422).
#[tokio::test]
async fn cai_dat_bat_mfa_tu_choi_gia_tri_la() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;
        let boss_bearer = bearer(&login(&app, "boss@example.com").await);
        turn_on_totp(&app, &boss_bearer).await;
        let answer = put_setting(&app, &boss_bearer, "yes").await;
        assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
    })
    .await
    .unwrap();
}

/// Đặt `auth.require_mfa` ở khách [`TENANT`] bằng `bearer`: (status, thân).
async fn put_setting(app: &TestApp, bearer: &str, value: &str) -> (StatusCode, Value) {
    let answer = app
        .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/settings/auth.require_mfa")
        .header("autoxide-tenant", TENANT)
        .header("authorization", bearer)
        .json(json!({"value": value}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

async fn set_require_mfa(app: &TestApp, bearer: &str, value: &str) {
    let (status, answer) = put_setting(app, bearer, value).await;
    assert!(status.is_success(), "{status} {answer}");
}

/// Khách có sẵn (khách mặc định do m0001 tạo, role `admin` từng không đòi MFA): sau migration role `admin` đòi MFA,
/// role khác giữ nguyên.
#[tokio::test]
async fn migration_bat_mfa_cho_admin_cua_khach_co_san() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database);
        let roles = tenant.db().read().find::<crate::role::entity::RoleRow>().all().await.unwrap();
        let admin = roles.iter().find(|role| role.all_permissions).unwrap();
        assert!(admin.requires_mfa, "{roles:?}");
        assert!(roles.iter().filter(|role| !role.all_permissions).all(|role| !role.requires_mfa));
    })
    .await
    .unwrap();
}

/// Sửa role `id` (tên `name`, không permission riêng) thành `requires_mfa` bằng `bearer`: (status, code).
async fn set_role_mfa(
    app: &TestApp,
    bearer: &str,
    role: &crate::role::Role,
    requires_mfa: bool,
) -> (StatusCode, Option<String>) {
    let body = json!({
        "name": role.name, "description": role.description, "permissions": role.permissions,
        "denies": role.denies, "requires_mfa": requires_mfa,
    });
    let path = format!("/roles/{}", role.id);
    let (status, answer) = call(app, "PUT", &path, Some(bearer), Some(body)).await;
    (status, answer["code"].as_str().map(str::to_owned))
}

/// Bật `requires_mfa` lấy quyền của người giữ role chưa có MFA: chỉ người trao được role đó mới bật được, và role `admin`
/// thì chỉ khi còn quản trị viên có MFA.
#[tokio::test]
async fn bat_doi_mfa_can_trao_duoc_role_va_khong_khoa_moi_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        crate::testing::admin_without_mfa(&acme).await;
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;
        let boss_bearer = bearer(&login(&app, "boss@example.com").await);

        let make = async |name: &str, permissions: &[&str], denies: &[&str]| {
            let input = RoleInput {
                denies: denies.iter().map(|name| (*name).to_owned()).collect(),
                requires_mfa: false,
                name: name.to_owned(),
                description: String::new(),
                permissions: permissions.iter().map(|name| (*name).to_owned()).collect(),
                grants: Vec::new(),
            };
            services.roles.create(&acme, Actor::system(), input).await.unwrap()
        };
        let editor = make("editor", &["auth.roles.manage", "auth.roles.read"], &[]).await;
        let strong = make("strong", &["auth.users.manage"], &[]).await;
        let weak = make("weak", &["auth.roles.read"], &[]).await;
        let barred = make("barred", &[], &["auth.users.manage"]).await;
        let low = person(&services, &acme, "low@example.com").await;
        let held = vec![editor.id];
        services.roles.set_user_roles(&acme, Actor::system(), low, held).await.unwrap();
        let low_bearer = bearer(&login(&app, "low@example.com").await);

        let page = PageRequest::first(50, Order::Asc);
        let roles = services.roles.list(&acme, &page).await.unwrap().data;
        let admin = roles.into_iter().find(|role| role.all_permissions).unwrap();
        let beyond = (StatusCode::FORBIDDEN, Some("auth.role_beyond_you".to_owned()));
        for role in [&admin, &strong] {
            assert_eq!(set_role_mfa(&app, &low_bearer, role, true).await, beyond, "{}", role.name);
        }
        // Role trao được (không hơn mình; role chỉ cấm vẫn cấm khi chờ MFA nên không mở gì): bật được.
        for role in [&weak, &barred] {
            let answer = set_role_mfa(&app, &low_bearer, role, true).await;
            assert_eq!(answer, (StatusCode::OK, None), "{}", role.name);
        }
        let locked = (StatusCode::CONFLICT, Some("auth.admin_needs_second_factor".to_owned()));
        assert_eq!(set_role_mfa(&app, &boss_bearer, &admin, true).await, locked);
        // MFA của người không phải quản trị viên, hay của quản trị viên đã bị khoá, không tính.
        turn_on_totp(&app, &low_bearer).await;
        let gone = person(&services, &acme, "gone@example.com").await;
        crate::testing::grant_admin(&acme, gone).await;
        turn_on_totp(&app, &bearer(&login(&app, "gone@example.com").await)).await;
        crate::user::entity_for_tests::disable(&acme, gone).await;
        // Quản trị viên có MFA nhưng chỉ có quyền trong một dải địa chỉ cũng không tính.
        let away = person(&services, &acme, "away@example.com").await;
        crate::testing::grant_admin(&acme, away).await;
        turn_on_totp(&app, &bearer(&login(&app, "away@example.com").await)).await;
        let write = acme.db().begin_write().await.unwrap();
        write
            .update::<UserRoleRow>()
            .set(UserRoleRow::CONDITIONS, Some(r#"{"allowed_ips":["203.0.113.0/24"]}"#.to_owned()))
            .filter(UserRoleRow::USER_ID.eq(away))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(set_role_mfa(&app, &boss_bearer, &admin, true).await, locked);
        let (status, me) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "bị từ chối thì không đổi gì: {me}");

        turn_on_totp(&app, &boss_bearer).await;
        let answer = set_role_mfa(&app, &boss_bearer, &admin, true).await;
        assert_eq!(answer, (StatusCode::OK, None));
        let (status, me) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        // Người có mọi permission trừ role `admin` cũng không trao được role `admin`: không tắt, không bật được.
        assert_eq!(set_role_mfa(&app, &low_bearer, &admin, false).await, beyond);
    })
    .await
    .unwrap();
}

/// API key của quản trị viên không dùng được permission khi tài khoản không còn MFA (role `admin` đòi MFA): 403
/// `mfa_enrollment_required`, như phiên đăng nhập.
#[tokio::test]
async fn api_key_cua_admin_khong_mfa_bi_giu() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;
        let boss_bearer = bearer(&login(&app, "boss@example.com").await);
        turn_on_totp(&app, &boss_bearer).await;
        let body =
            json!({"name": "ci", "current_password": PASSWORD, "permissions": ["auth.users.read"]});
        let (status, made) = call(&app, "POST", "/api-keys", Some(&boss_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let key = format!("Bearer {}", made["data"]["key"].as_str().unwrap());
        let (status, listed) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        // MFA bị gỡ (vd quản trị viên khác xoá): key giữ lại nhưng permission chờ MFA.
        let transaction = acme.db().begin_write().await.unwrap();
        transaction
            .delete::<crate::mfa::entity::TotpRow>()
            .filter(crate::mfa::entity::TotpRow::USER_ID.eq(boss))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, refused) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "mfa_enrollment_required", "{refused}");
    })
    .await
    .unwrap();
}

/// Đặt email của `id` là đã xác minh (như sau khi chủ bấm link xác minh).
async fn mark_verified(services: &crate::testing::Services, id: Uuid) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
    write
        .sql("UPDATE auth_user SET email_verified_at = :now WHERE id = :id")
        .bind("now", Timestamp::now())
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Quản trị viên chưa bật MFA, email đã xác minh: kẻ chỉ có mật khẩu không tự bật TOTP / passkey của mình được —
/// yếu tố thứ hai ĐẦU TIÊN cần token xác nhận lại phát qua mail (giữ hộp thư); mật khẩu hay token có được bằng mật
/// khẩu bị từ chối (403 `auth.mfa_enrollment_mailbox_required`). Token qua mail thì bật được. Người không bị role đòi
/// MFA, hay email chưa xác minh (tài khoản người vận hành tạo): mật khẩu vẫn đủ.
#[tokio::test]
async fn yeu_to_dau_tien_cua_admin_can_chung_minh_hop_thu() {
    TestDatabase::run(async |test| {
        let (app, services) = tenant_app(test).await;
        let acme = app.tenant(TENANT).await.unwrap();
        let boss = person(&services, &acme, "boss@example.com").await;
        crate::testing::grant_admin(&acme, boss).await;
        mark_verified(&services, boss).await;
        let boss_bearer = bearer(&login(&app, "boss@example.com").await);
        let refused = |answer: &Value| answer["code"] == "auth.mfa_enrollment_mailbox_required";

        let body = json!({"current_password": PASSWORD});
        let (status, answer) =
            call(&app, "POST", "/me/mfa/totp", Some(&boss_bearer), Some(body.clone())).await;
        assert!(status == StatusCode::FORBIDDEN && refused(&answer), "{status} {answer}");
        let (status, answer) =
            call(&app, "POST", "/me/passkeys/registration", Some(&boss_bearer), Some(body)).await;
        assert!(status == StatusCode::FORBIDDEN && refused(&answer), "{status} {answer}");
        // Token xác nhận lại có bằng mật khẩu: không chứng minh giữ hộp thư.
        let body = json!({"method": "password", "password": PASSWORD});
        let (status, issued) =
            call(&app, "POST", "/me/reauth", Some(&boss_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        let body = json!({"reauth_token": issued["data"]["reauth_token"]});
        let (status, answer) =
            call(&app, "POST", "/me/mfa/totp", Some(&boss_bearer), Some(body)).await;
        assert!(status == StatusCode::FORBIDDEN && refused(&answer), "{status} {answer}");

        // Đổi email sang hộp thư khác cũng cần token qua mail: không thì kẻ có mật khẩu đổi email rồi qua bước hộp thư.
        let body = json!({"new_email": "attacker@example.net", "current_password": PASSWORD});
        let (status, answer) =
            call(&app, "POST", "/me/email", Some(&boss_bearer), Some(body)).await;
        assert!(status == StatusCode::FORBIDDEN && refused(&answer), "{status} {answer}");

        // Token qua mail: bật được, và từ đó quản trị được.
        let body = json!({"method": "email_link"});
        let (status, mailed) =
            call(&app, "POST", "/me/reauth", Some(&boss_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{mailed}");
        let body = json!({"reauth_token": crate::testing::last_token(&services)});
        let (status, setup) =
            call(&app, "POST", "/me/mfa/totp", Some(&boss_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{setup}");
        let secret = setup["data"]["secret"].as_str().unwrap();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let body = json!({"code": code_at(secret, now)});
        let (status, on) =
            call(&app, "POST", "/me/mfa/totp/confirm", Some(&boss_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{on}");
        let (status, listed) = call(&app, "GET", "/users", Some(&boss_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        // Email chưa xác minh (người vận hành tạo, có thể chưa có SMTP): mật khẩu vẫn đủ — không khoá chết.
        let second = person(&services, &acme, "second@example.com").await;
        crate::testing::grant_admin(&acme, second).await;
        turn_on_totp(&app, &bearer(&login(&app, "second@example.com").await)).await;
        // Không bị role đòi MFA: mật khẩu vẫn đủ, kể cả email đã xác minh.
        let plain = person(&services, &acme, "plain@example.com").await;
        mark_verified(&services, plain).await;
        turn_on_totp(&app, &bearer(&login(&app, "plain@example.com").await)).await;
    })
    .await
    .unwrap();
}
