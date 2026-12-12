//! Tool MCP `list_oauth_grants` / `revoke_oauth_grant`: cùng hàm và permission với REST; quyền đọc chỉ xem được,
//! không thu hồi; khách khác không thấy, không thu hồi được grant của khách nhà. Cả SQLite và Postgres.

use super::*;
use autoxide_testkit::tool;

/// Tài khoản `email` với role mới chỉ có `permissions`; trả header `Authorization` của phiên nó.
async fn holder(
    test: &TestDatabase,
    app: &TestApp,
    admin: &str,
    tenant: &TenantContext,
    permissions: &[&str],
) -> String {
    let body = json!({"name": "grants", "permissions": permissions});
    let (status, _, role) = call(app, "POST", "/roles", Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    let services = crate::testing::services(test).await;
    let input = NewUser {
        email: "helper@example.com".to_owned(),
        name: "Helper".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let helper = services.users.create(tenant, Actor::system(), input).await.unwrap();
    let body = json!({"role_ids": [role["data"]["id"]]});
    let path = format!("/users/{}/roles", helper.id);
    let (status, _, saved) = call(app, "PUT", &path, Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    bearer(app, "helper@example.com", PASSWORD).await
}

#[tokio::test]
async fn tool_xem_va_thu_hoi_grant_oauth() {
    TestDatabase::run(async |test| {
        let (app, session, tenant) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();

        // Quyền đọc: thấy grant qua tool và REST, không có tool thu hồi.
        let reader = holder(test, &app, &session, &tenant, &["auth.oauth_grants.read"]).await;
        let client = app.mcp(reader.trim_start_matches("Bearer ")).await.unwrap();
        let answer =
            client.call_tool(tool("auth.list_oauth_grants", json!({"count": true}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let listed = answer.structured_content.unwrap();
        assert_eq!(listed["data"][0]["client_id"], json!(client_id), "{listed}");
        assert_eq!(listed["pagination"]["total"], 1, "{listed}");
        let grant = listed["data"][0]["id"].as_str().unwrap().to_owned();
        let (status, _, _) = call(&app, "GET", "/oauth-grants", Some(&reader), None).await;
        assert_eq!(status, StatusCode::OK);
        let error = client
            .call_tool(tool("auth.revoke_oauth_grant", json!({"id": grant})))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Unknown tool"), "{error}");
        let (status, _, _) =
            call(&app, "DELETE", &format!("/oauth-grants/{grant}"), Some(&reader), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(mcp_status(&app, &access).await, StatusCode::OK);

        // Quản trị viên thu hồi qua tool: token của client hết dùng được; gọi lại vẫn được.
        let admin = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
        for _ in 0..2 {
            let answer = admin
                .call_tool(tool("auth.revoke_oauth_grant", json!({"id": grant})))
                .await
                .unwrap();
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            assert!(answer.structured_content.unwrap()["data"]["revoked_at"].is_string());
        }
        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_grant_oauth_khong_cham_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, session, _) = oauth_setup_with(test, |builder| builder.tenant("other")).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let (_, _, grants) = call(&app, "GET", "/oauth-grants", Some(&session), None).await;
        let grant = grants["data"][0]["id"].as_str().unwrap().to_owned();

        let services = crate::testing::services(test).await;
        let other = app.tenant("other").await.unwrap();
        let input = NewUser {
            email: "boss@other.example".to_owned(),
            name: "Other".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&other, Actor::system(), input, true).await.unwrap();
        let body = json!({"email": "boss@other.example", "password": PASSWORD});
        let response = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "other")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let token = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let stranger = app.mcp(&token).await.unwrap();

        let answer = stranger.call_tool(tool("auth.list_oauth_grants", json!({}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let listed = answer.structured_content.unwrap();
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        let answer = stranger
            .call_tool(tool("auth.revoke_oauth_grant", json!({"id": grant})))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content.unwrap()["code"], "auth.oauth_grant_not_found");
        assert_eq!(mcp_status(&app, &access).await, StatusCode::OK);
    })
    .await
    .unwrap();
}
