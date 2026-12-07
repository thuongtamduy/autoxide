//! Trao quyền rủi ro cao đòi xác nhận lại (step-up, bước 54 P5), trên cả SQLite và Postgres: phiên cũ của quản trị viên
//! không trao được role `admin` / role có permission `destructive` / `money` / khách đánh dấu — qua `PUT /users/{id}/roles`,
//! membership, lời mời, sửa role, xoá role cấm, luật kích hoạt, REST và MCP như nhau — còn role thường thì vẫn trao được;
//! xác nhận lại xong thì làm được; luật tự động bị chặn (`step_up_not_automatable`); người gọi không gắn `StepUp`
//! (API key, job) không bị hỏi.

use autoxide_kernel::access::{AccessPath, Principal, Scope};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, call};
use crate::role::{Role, RoleInput};
use crate::session::entity::RefreshTokenRow;
use crate::testing::Services;
use crate::user::NewUser;

/// Permission `destructive` của module `auth` (thu hồi API key người khác).
const RISKY_PERMISSION: &str = "auth.api_keys.manage";

fn role_input(name: &str, grants: &[&str], denies: &[&str]) -> RoleInput {
    RoleInput {
        name: name.to_owned(),
        description: String::new(),
        permissions: grants.iter().map(|name| (*name).to_owned()).collect(),
        grants: Vec::new(),
        requires_mfa: false,
        denies: denies.iter().map(|name| (*name).to_owned()).collect(),
    }
}

/// Ba role: `risky` (permission `destructive`), `plain` (permission thường), `banned` (cấm permission `destructive`).
struct Roles {
    risky: Role,
    plain: Role,
    banned: Role,
}

async fn roles(services: &Services) -> Roles {
    let tenant = &services.tenant;
    let make = async |name: &str, grants: &[&str], denies: &[&str]| {
        services
            .roles
            .create(tenant, Actor::system(), role_input(name, grants, denies))
            .await
            .unwrap()
    };
    Roles {
        risky: make("risky", &[RISKY_PERMISSION], &[]).await,
        plain: make("plain", &["notes.write"], &[]).await,
        banned: make("banned", &["notes.read"], &[RISKY_PERMISSION]).await,
    }
}

/// Quản trị viên `root@example.com` đăng nhập; trả (token phiên cũ 20 phút, refresh token của nó).
async fn stale_admin(app: &TestApp, services: &Services) -> (String, Value) {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let body = json!({"email": "root@example.com", "password": PASSWORD});
    let (status, _, login) = call(app, "POST", "/login", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    let old = Timestamp::now() - Duration::from_mins(20);
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let body = json!({"refresh_token": login["data"]["refresh_token"]});
    let (status, _, renewed) = call(app, "POST", "/refresh", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let token = renewed["data"]["access_token"].as_str().unwrap().to_owned();
    (token, renewed["data"].clone())
}

/// Xác nhận lại bằng mật khẩu từ phiên `stale`: trả access token mới.
async fn reauth(app: &TestApp, stale: &str) -> String {
    let proof = json!({"method": "password", "password": PASSWORD});
    let bearer = format!("Bearer {stale}");
    let (status, _, confirmed) = call(app, "POST", "/me/reauth", Some(&bearer), Some(proof)).await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    confirmed["data"]["access_token"].as_str().unwrap().to_owned()
}

fn assert_step_up(status: StatusCode, body: &Value) {
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("step_up_required")),
        "{body}"
    );
    assert!(body.to_string().contains("auth.roles.grant"), "{body}");
}

async fn staff(services: &Services, email: &str) -> Uuid {
    let user = NewUser {
        email: email.to_owned(),
        name: "Bob".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), user).await.unwrap().id
}

#[tokio::test]
async fn phien_cu_khong_trao_duoc_role_rui_ro_cao_qua_rest() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let roles = roles(&services).await;
        let bob = staff(&services, "bob@example.com").await;
        let root = root_of(services.tenant.id()).as_uuid();
        let (stale, _) = stale_admin(&app, &services).await;
        let old = format!("Bearer {stale}");
        let user_roles = format!("/users/{bob}/roles");
        let memberships = format!("/users/{bob}/memberships");

        // Role rủi ro cao: mọi đường trao đều đòi xác nhận lại.
        let body = json!({"role_ids": [roles.risky.id]});
        let (status, _, refused) = call(&app, "PUT", &user_roles, Some(&old), Some(body)).await;
        assert_step_up(status, &refused);
        let body = json!({"memberships": [{"org_id": root, "role_ids": [roles.plain.id, roles.risky.id]}]});
        let (status, _, refused) = call(&app, "PUT", &memberships, Some(&old), Some(body)).await;
        assert_step_up(status, &refused);
        let body = json!({"email": "carol@example.com", "role_ids": [roles.risky.id]});
        let (status, _, refused) = call(&app, "POST", "/invitations", Some(&old), Some(body)).await;
        assert_step_up(status, &refused);
        let body = json!({"name": "plain", "permissions": ["notes.write", RISKY_PERMISSION]});
        let plain = format!("/roles/{}", roles.plain.id);
        let (status, _, refused) = call(&app, "PUT", &plain, Some(&old), Some(body)).await;
        assert_step_up(status, &refused);
        let banned = format!("/roles/{}", roles.banned.id);
        let (status, _, refused) = call(&app, "DELETE", &banned, Some(&old), None).await;
        assert_step_up(status, &refused);
        let body = json!({"max_minutes": 60, "requires_approval": false});
        let rule = format!("/roles/{}/activation", roles.risky.id);
        let (status, _, refused) = call(&app, "PUT", &rule, Some(&old), Some(body.clone())).await;
        assert_step_up(status, &refused);
        // Không gì được ghi.
        let held = services.roles.user_roles(&services.tenant, bob).await.unwrap();
        assert!(held.is_empty(), "{held:?}");

        // Role thường: phiên cũ vẫn trao, sửa được.
        let body = json!({"role_ids": [roles.plain.id]});
        let (status, _, answer) = call(&app, "PUT", &user_roles, Some(&old), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let body = json!({"memberships": [{"org_id": root, "role_ids": [roles.plain.id]}]});
        let (status, _, answer) = call(&app, "PUT", &memberships, Some(&old), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let body = json!({"email": "dan@example.com", "role_ids": [roles.plain.id]});
        let (status, _, answer) = call(&app, "POST", "/invitations", Some(&old), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        let body = json!({"name": "plain", "permissions": ["notes.write", "notes.read"]});
        let (status, _, answer) = call(&app, "PUT", &plain, Some(&old), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        // Xác nhận lại: làm được.
        let fresh = format!("Bearer {}", reauth(&app, &stale).await);
        let body = json!({"role_ids": [roles.plain.id, roles.risky.id]});
        let (status, _, answer) = call(&app, "PUT", &user_roles, Some(&fresh), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let body = json!({"email": "carol@example.com", "role_ids": [roles.risky.id]});
        let (status, _, answer) = call(&app, "POST", "/invitations", Some(&fresh), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        let body = json!({"name": "plain", "permissions": ["notes.write", RISKY_PERMISSION]});
        let (status, _, answer) = call(&app, "PUT", &plain, Some(&fresh), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, _, answer) = call(&app, "PUT", &rule, Some(&fresh), Some(json!({"max_minutes": 60, "requires_approval": false}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, _, answer) = call(&app, "DELETE", &banned, Some(&fresh), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");

        // Bob giữ role rủi ro cao: phiên cũ không gỡ đi rồi trao lại được, cũng không đổi nó thành "đủ điều kiện" rồi
        // ngược lại — mọi lần ghi khác đi với role đó đều hỏi; ghi lại y hệt thì không.
        let same = json!({"memberships": [{"org_id": root, "role_ids": [roles.plain.id, roles.risky.id]}]});
        let (status, _, answer) = call(&app, "PUT", &memberships, Some(&old), Some(same)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let eligible = json!({"memberships": [{"org_id": root, "role_ids": [roles.plain.id, roles.risky.id],
            "eligible_role_ids": [roles.risky.id]}]});
        let (status, _, refused) = call(&app, "PUT", &memberships, Some(&old), Some(eligible.clone())).await;
        assert_step_up(status, &refused);
        let (status, _, answer) = call(&app, "PUT", &memberships, Some(&fresh), Some(eligible)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let standing = json!({"memberships": [{"org_id": root, "role_ids": [roles.plain.id, roles.risky.id]}]});
        let (status, _, refused) = call(&app, "PUT", &memberships, Some(&old), Some(standing)).await;
        assert_step_up(status, &refused);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_doi_xac_nhan_lai_nhu_rest() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let roles = roles(&services).await;
        let bob = staff(&services, "bob@example.com").await;
        let (stale, _) = stale_admin(&app, &services).await;

        let client = app.mcp(&stale).await.unwrap();
        let risky = json!({"user_id": bob, "role_ids": [roles.risky.id]});
        let answer = client.call_tool(tool("auth.set_user_roles", risky.clone())).await.unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        let refused = answer.structured_content.unwrap();
        assert_eq!(refused["code"], "step_up_required", "{refused}");
        let replace = json!({"id": roles.plain.id, "name": "plain", "permissions": ["notes.write", RISKY_PERMISSION]});
        let answer = client.call_tool(tool("auth.replace_role", replace.clone())).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "step_up_required");
        let plain = json!({"user_id": bob, "role_ids": [roles.plain.id]});
        let answer = client.call_tool(tool("auth.set_user_roles", plain)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();

        let fresh = reauth(&app, &stale).await;
        let client = app.mcp(&fresh).await.unwrap();
        let answer = client.call_tool(tool("auth.set_user_roles", risky)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let answer = client.call_tool(tool("auth.replace_role", replace)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luat_tu_dong_khong_trao_role_rui_ro_cao_api_key_khong_bi_hoi() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let roles = roles(&services).await;
        let bob = staff(&services, "bob@example.com").await;
        let admin = staff(&services, "admin@example.com").await;
        let window = Duration::from_mins(15);

        // Luật tự động: role rủi ro cao bị chặn kể cả khi người chạy luật toàn quyền; role thường thì được.
        let rule = Principal::with_all_permissions(admin)
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        let error = services
            .roles
            .set_user_roles_as(&tenant, &rule, bob, vec![roles.risky.id])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_not_automatable");
        let error = services
            .roles
            .update_as(
                &tenant,
                &rule,
                roles.plain.id,
                role_input("plain", &["notes.write", RISKY_PERMISSION], &[]),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_not_automatable");
        services.roles.set_user_roles_as(&tenant, &rule, bob, vec![roles.plain.id]).await.unwrap();

        // Không gắn `StepUp` (API key, job): không bị hỏi.
        let key = Principal::with_all_permissions(admin);
        services.roles.set_user_roles_as(&tenant, &key, bob, vec![roles.risky.id]).await.unwrap();

        // Gỡ role cấm permission nhạy cảm là bỏ cấm: phiên cũ bị hỏi.
        let stale = Principal::with_all_permissions(admin).with_step_up(StepUp::new(None, window));
        services.roles.set_user_roles_as(&tenant, &key, bob, vec![roles.banned.id]).await.unwrap();
        let error =
            services.roles.set_user_roles_as(&tenant, &stale, bob, vec![]).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");

        // Permission khách đánh dấu cũng là rủi ro cao; nới độ sâu của nó (unit → tenant) cũng là trao, thu hẹp thì không.
        let carol = staff(&services, "carol@example.com").await;
        let marked = Principal::with_all_permissions(admin)
            .with_step_up(StepUp::new(None, window).with_marked(["notes.read".to_owned()]));
        let scoped = |name: &str, scope: Scope| {
            let mut input = role_input(name, &[], &[]);
            input.grants = vec![("notes.read".to_owned(), scope)];
            input
        };
        let narrow = services
            .roles
            .create(&tenant, Actor::system(), scoped("narrow", Scope::Unit))
            .await
            .unwrap();
        let error = services
            .roles
            .set_user_roles_as(&tenant, &marked, carol, vec![narrow.id])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let error = services
            .roles
            .update_as(&tenant, &marked, narrow.id, scoped("narrow", Scope::Tenant), None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let wide = services
            .roles
            .create(&tenant, Actor::system(), scoped("wide", Scope::Tenant))
            .await
            .unwrap();
        services
            .roles
            .update_as(&tenant, &marked, wide.id, scoped("wide", Scope::Unit), None)
            .await
            .unwrap();
        // Role không có permission nhạy cảm: không hỏi.
        services
            .roles
            .set_user_roles_as(&tenant, &marked, carol, vec![roles.plain.id])
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// Khách bật `auth.api_keys.require_approval`: key do người giữ quyền duyệt tạo chỉ chạy ngay khi phiên qua được step-up
/// (như khi duyệt) — phiên cũ (mật khẩu nhập lúc tạo vẫn đúng) thì key chờ duyệt, không bị chặn tạo.
#[tokio::test]
async fn nguoi_duyet_tu_tao_key_trong_phien_cu_thi_key_cho_duyet() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (stale, _) = stale_admin(&app, &services).await;
        let fresh = format!("Bearer {}", reauth(&app, &stale).await);
        let answer = app
            .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/settings/auth.api_keys.require_approval")
            .header("authorization", &fresh)
            .json(json!({"value": "true"}))
            .send()
            .await
            .unwrap();
        assert!(answer.status_code().is_success(), "{answer:?}");
        let create = async |bearer: &str, name: &str| {
            let body = json!({"name": name, "current_password": PASSWORD, "permissions": ["auth.users.read"]});
            let (status, _, created) = call(&app, "POST", "/api-keys", Some(bearer), Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            created["data"]["status"].as_str().unwrap().to_owned()
        };
        assert_eq!(create(&format!("Bearer {stale}"), "old").await, "pending");
        assert_eq!(create(&fresh, "new").await, "active");
    })
    .await
    .unwrap();
}

/// Luật tự động chạy bằng quyền dựng lại của người bật luật, có gắn danh sách khách đánh dấu (không đòi gì): role chỉ có
/// permission khách đánh dấu cũng là rủi ro cao — luật không trao được (kiểm độc lập vòng 1).
#[tokio::test]
async fn luat_tu_dong_khong_trao_role_co_permission_khach_danh_dau() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let bob = staff(&services, "bob@example.com").await;
        let mut input = role_input("readers", &[], &[]);
        input.grants = vec![("notes.read".to_owned(), Scope::Tenant)];
        let readers = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
        let marked = StepUp::new(None, Duration::from_mins(15))
            .with_marked(["notes.read".to_owned()])
            .not_enforced();
        let rule = Principal::with_all_permissions(Uuid::now_v7())
            .with_step_up(marked)
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        let error = services
            .roles
            .set_user_roles_as(&tenant, &rule, bob, vec![readers.id])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_not_automatable");
        // Không đánh dấu: role thường, luật trao được.
        let plain = Principal::with_all_permissions(Uuid::now_v7())
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        services.roles.set_user_roles_as(&tenant, &plain, bob, vec![readers.id]).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đặt mật khẩu đầu / gỡ MFA của người khác mở đường vào tài khoản đó: phiên cũ bị đòi xác nhận lại (kiểm độc lập vòng 1).
#[tokio::test]
async fn phien_cu_khong_mo_cua_vao_tai_khoan_nguoi_khac() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let bob = staff(&services, "bob@example.com").await;
        let (stale, _) = stale_admin(&app, &services).await;
        let old = format!("Bearer {stale}");
        let password = format!("/users/{bob}/password");
        let mfa = format!("/users/{bob}/mfa");
        let body = json!({"password": "another long passphrase here"});
        let (status, _, refused) =
            call(&app, "PUT", &password, Some(&old), Some(body.clone())).await;
        assert_eq!(refused["code"], "step_up_required", "{status} {refused}");
        let (status, _, refused) = call(&app, "DELETE", &mfa, Some(&old), None).await;
        assert_eq!(refused["code"], "step_up_required", "{status} {refused}");
        // Mở lại tài khoản đang khoá (khoá thì không hỏi); trỏ link trong mail về tên miền khác.
        let user = format!("/users/{bob}");
        let (status, _, answer) =
            call(&app, "PATCH", &user, Some(&old), Some(json!({"disabled": true}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, _, refused) =
            call(&app, "PATCH", &user, Some(&old), Some(json!({"disabled": false}))).await;
        assert_eq!(refused["code"], "step_up_required", "{status} {refused}");
        let client = app.mcp(&stale).await.unwrap();
        let answer = client
            .call_tool(tool("auth.update_user", json!({"id": bob, "disabled": false})))
            .await
            .unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "step_up_required");
        client.cancel().await.unwrap();
        let answer = app
            .request(
                autoxide_testkit::http::Method::PUT,
                "/api/v1/kernel/settings/kernel.public_url",
            )
            .header("authorization", &old)
            .json(json!({"value": "https://attacker.example"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["code"], "step_up_required", "{answer:?}");
        // Link trong mail theo khách (nhóm `link`) thắng `kernel.public_url`: cũng đòi.
        let answer = app
            .request(
                autoxide_testkit::http::Method::PUT,
                "/api/v1/kernel/settings/auth.link.password_reset",
            )
            .header("authorization", &old)
            .json(json!({"value": "https://attacker.example/r?token={token}"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["code"], "step_up_required", "{answer:?}");

        let fresh = format!("Bearer {}", reauth(&app, &stale).await);
        let (status, _, answer) =
            call(&app, "PATCH", &user, Some(&fresh), Some(json!({"disabled": false}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, _, answer) = call(&app, "PUT", &password, Some(&fresh), Some(body)).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::CONFLICT, Some("auth.password_already_set"))
        );
        let (status, _, answer) = call(&app, "DELETE", &mfa, Some(&fresh), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    })
    .await
    .unwrap();
}

/// Trao permission `sensitive_data` (xem dữ liệu cá nhân; đổi cấu hình khách, duyệt API key…) cũng là trao quyền rủi ro
/// cao: tài khoản đồng phạm luôn qua được step-up bằng phiên mới của nó (kiểm độc lập vòng 2).
#[tokio::test]
async fn trao_quyen_xem_du_lieu_ca_nhan_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let bob = staff(&services, "bob@example.com").await;
        let readers = services
            .roles
            .create(&tenant, Actor::system(), role_input("people", &["auth.users.read"], &[]))
            .await
            .unwrap();
        let stale = Principal::with_all_permissions(Uuid::now_v7())
            .with_step_up(StepUp::new(None, Duration::from_mins(15)));
        let error = services
            .roles
            .set_user_roles_as(&tenant, &stale, bob, vec![readers.id])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let fresh = Principal::with_all_permissions(Uuid::now_v7())
            .with_step_up(StepUp::new(Some(Timestamp::now()), Duration::from_mins(15)));
        services.roles.set_user_roles_as(&tenant, &fresh, bob, vec![readers.id]).await.unwrap();
    })
    .await
    .unwrap();
}

/// Quyền dựng lại không có phiên (`principal_of`: người luật tự động chạy thay) mang danh sách khách đánh dấu ở dạng không
/// đòi: không chặn việc thường, nhưng chỗ trao quyền nhận ra permission đánh dấu (kiểm độc lập vòng 3).
#[tokio::test]
async fn quyen_dung_lai_mang_danh_sach_khach_danh_dau() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let settings = std::sync::Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let policy = crate::step_up::StepUpPolicy {
            window: Duration::from_mins(15),
            settings: Some(settings.clone()),
        };
        let owner = Uuid::now_v7();
        // Khách chưa đánh dấu gì: không gắn gì.
        let plain =
            policy.marked_only(&tenant, Principal::with_all_permissions(owner)).await.unwrap();
        assert!(plain.step_up().is_none());
        settings.set(tenant.id(), "auth.step_up_permissions", "notes.read");
        let marked =
            policy.marked_only(&tenant, Principal::with_all_permissions(owner)).await.unwrap();
        let step_up = marked.step_up().unwrap();
        assert!(step_up.is_marked("notes.read") && !step_up.is_enforced());
        // Không đòi khi tự dùng (như job) ...
        assert!(marked.require_fresh_named("notes.read").is_ok());
        // ... nhưng luật tự động không trao được role có permission đánh dấu.
        let bob = staff(&services, "bob@example.com").await;
        let mut input = role_input("readers", &[], &[]);
        input.grants = vec![("notes.read".to_owned(), Scope::Tenant)];
        let readers = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
        let rule = marked.with_access(AccessPath::Automation(Uuid::now_v7()));
        let error = services
            .roles
            .set_user_roles_as(&tenant, &rule, bob, vec![readers.id])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_not_automatable");
    })
    .await
    .unwrap();
}
