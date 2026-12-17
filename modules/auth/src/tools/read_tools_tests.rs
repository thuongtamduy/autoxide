//! Tool đọc chỉ cần permission đọc (`auth.passkeys.read`, `auth.guardrails.read`, `auth.scim.read`,
//! `auth.delegations.read`): gọi được qua MCP và REST với đúng quyền đọc, không gỡ / sửa được gì, và không thấy dữ
//! liệu của khách khác. Cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::json;
use uuid::Uuid;

use super::admin_tests::{add_passkey, boss, refused, run};
use crate::http::test_support::{PASSWORD, app, app_built, bearer, bearer_home, call};
use crate::testing::Services;
use crate::user::NewUser;

const READ: [&str; 4] =
    ["auth.passkeys.read", "auth.guardrails.read", "auth.scim.read", "auth.delegations.read"];

/// Tài khoản `email` với một role mới tên `role` chỉ có `permissions` (quản trị viên `admin` tạo và gán qua REST);
/// trả header `Authorization` của phiên nó.
pub(super) async fn holder(
    app: &TestApp,
    services: &Services,
    admin: &str,
    (email, role): (&str, &str),
    permissions: &[&str],
) -> String {
    let body = json!({"name": role, "permissions": permissions});
    let (status, _, made) = call(app, "POST", "/roles", Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let input = NewUser {
        email: email.to_owned(),
        name: role.to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let user = services.users.create(&services.tenant, Actor::system(), input).await.unwrap();
    let body = json!({"role_ids": [made["data"]["id"]]});
    let path = format!("/users/{}/roles", user.id);
    let (status, _, saved) = call(app, "PUT", &path, Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    bearer(app, email, PASSWORD).await
}

/// Quản trị viên của khách `slug` (đăng nhập với header chọn khách): (id, access token).
pub(super) async fn admin_in(
    services: &Services,
    app: &TestApp,
    tenant: &TenantContext,
    slug: &str,
) -> (Uuid, String) {
    let email = format!("boss@{slug}.example");
    let input =
        NewUser { email: email.clone(), name: email.clone(), password: Some(PASSWORD.to_owned()) };
    let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
    let write = tenant.db().begin_write().await.unwrap();
    crate::role::grant_admin(&write, tenant, id).await.unwrap();
    write.commit().await.unwrap();
    crate::testing::admin_without_mfa(tenant).await;
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", slug)
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    (id, response.json()["data"]["access_token"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn tool_doc_chi_can_permission_doc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, _) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let ada_session = bearer(&app, "ada@example.com", PASSWORD).await;
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let passkey = add_passkey(&app, &ada_session, 1).await;
        let reader = holder(&app, &services, &admin, ("rita@example.com", "reader"), &READ).await;
        let client = app.mcp(reader.trim_start_matches("Bearer ")).await.unwrap();

        let listed =
            run(&client, "auth.list_user_passkeys", json!({"id": ada, "count": true})).await;
        assert_eq!(listed["data"][0]["id"], json!(passkey), "{listed}");
        assert_eq!(listed["pagination"]["total"], 1, "{listed}");
        for name in [
            "auth.list_guardrails",
            "auth.list_scim_groups",
            "auth.list_scim_group_mappings",
            "auth.list_scim_tokens",
            "auth.list_child_tenants",
        ] {
            let page = run(&client, name, json!({})).await;
            assert!(page["data"].as_array().unwrap().is_empty(), "{name}: {page}");
            assert!(page["pagination"].is_object(), "{name}: {page}");
        }
        // Tham số trang sai: cùng lỗi với REST.
        let answer =
            client.call_tool(tool("auth.list_scim_tokens", json!({"limit": 0}))).await.unwrap();
        assert_eq!(refused(&answer), "validation_failed");

        // REST: quyền đọc là đủ cho cùng các danh sách.
        for path in [
            format!("/users/{ada}/passkeys"),
            "/guardrails".to_owned(),
            "/scim/groups".to_owned(),
            "/scim/group-mappings".to_owned(),
            "/scim/tokens".to_owned(),
            "/delegations/tenants".to_owned(),
        ] {
            let (status, _, body) = call(&app, "GET", &path, Some(&reader), None).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
        }

        // Quyền đọc không gỡ được gì: tool quản lý không hiện, REST từ chối.
        let input = json!({"id": ada, "passkey_id": passkey});
        let error = client.call_tool(tool("auth.remove_user_passkey", input)).await.unwrap_err();
        assert!(error.to_string().contains("Unknown tool"), "{error}");
        let path = format!("/users/{ada}/passkeys/{passkey}");
        let (status, _, _) = call(&app, "DELETE", &path, Some(&reader), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Người có permission mình không có: không xem được passkey của họ, như REST.
        let boss_id =
            services.users.find_by_email(&tenant, "boss@example.com").await.unwrap().unwrap().id;
        let answer = client
            .call_tool(tool("auth.list_user_passkeys", json!({"id": boss_id})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.target_has_more_permissions");
        let path = format!("/users/{boss_id}/passkeys");
        let (status, _, body) = call(&app, "GET", &path, Some(&reader), None).await;
        assert_eq!(body["code"], "auth.target_has_more_permissions", "{status} {body}");
    })
    .await
    .unwrap();
}

/// Quản trị viên khách khác không thấy passkey, token SCIM của khách nhà qua tool.
#[tokio::test]
async fn tool_doc_khong_thay_du_lieu_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder.tenant("other")).await;
        let (admin, client) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let ada_session = bearer_home(&app, "ada@example.com", PASSWORD).await;
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        add_passkey(&app, &ada_session, 1).await;
        crate::scim::tests::scim_token(&app, &admin, None).await;
        let tokens = run(&client, "auth.list_scim_tokens", json!({})).await;
        assert_eq!(tokens["data"].as_array().unwrap().len(), 1, "{tokens}");

        let other = app.tenant("other").await.unwrap();
        let (_, token) = admin_in(&services, &app, &other, "other").await;
        let stranger = app.mcp(&token).await.unwrap();
        let answer =
            stranger.call_tool(tool("auth.list_user_passkeys", json!({"id": ada}))).await.unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");
        for name in
            ["auth.list_scim_tokens", "auth.list_scim_groups", "auth.list_scim_group_mappings"]
        {
            let page = run(&stranger, name, json!({})).await;
            assert!(page["data"].as_array().unwrap().is_empty(), "{name}: {page}");
        }
    })
    .await
    .unwrap();
}

/// `auth.get_user_memberships`: cùng trang như REST `GET /users/{id}/memberships`, chỉ cần `auth.users.read`.
#[tokio::test]
async fn tool_membership_cua_mot_nguoi_khop_rest() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, _) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let reader =
            holder(&app, &services, &admin, ("rita@example.com", "reader"), &["auth.users.read"])
                .await;
        let rita =
            services.users.find_by_email(&tenant, "rita@example.com").await.unwrap().unwrap().id;
        let client = app.mcp(reader.trim_start_matches("Bearer ")).await.unwrap();

        let page =
            run(&client, "auth.get_user_memberships", json!({"user_id": rita, "count": true}))
                .await;
        let path = format!("/users/{rita}/memberships?count=true");
        let (status, _, rest) = call(&app, "GET", &path, Some(&reader), None).await;
        assert_eq!(status, StatusCode::OK, "{rest}");
        assert_eq!(page["data"], rest["data"], "{page}");
        assert_eq!(page["pagination"]["total"], 1, "{page}");
        assert_eq!(page["data"][0]["roles"].as_array().unwrap().len(), 1, "{page}");
        // Người lạ: cùng lỗi như REST.
        let answer = client
            .call_tool(tool("auth.get_user_memberships", json!({"user_id": Uuid::now_v7()})))
            .await
            .unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");
    })
    .await
    .unwrap();
}
