//! Tool MCP `list_oauth_grants` / `revoke_oauth_grant`: cùng hàm và permission với REST; quyền đọc chỉ xem được,
//! không thu hồi; khách khác không thấy, không thu hồi được grant của khách nhà. Cả SQLite và Postgres.

use super::setup::oauth_services;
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
        crate::testing::admin_without_mfa(&other).await;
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

/// Thu hồi qua tool khi bản đọc bị đóng băng như bản sao trễ: grant đọc từ bản vừa commit, kết quả mang `revoked_at`.
#[tokio::test]
async fn tool_thu_hoi_grant_du_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let (app, session, _) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let (_, _, grants) = call(&app, "GET", "/oauth-grants", Some(&session), None).await;
        let grant = grants["data"][0]["id"].as_str().unwrap().to_owned();
        let admin = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();

        test.freeze_reads(app.database()).await.unwrap();
        let answer =
            admin.call_tool(tool("auth.revoke_oauth_grant", json!({"id": grant}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let revoked = answer.structured_content.unwrap();
        assert!(revoked["data"]["revoked_at"].is_string(), "{revoked}");
        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Token OAuth của client không thấy tool cần phiên đăng nhập bằng mật khẩu (như API key); tool cho mọi người đăng
/// nhập vẫn thấy.
#[tokio::test]
async fn token_oauth_khong_thay_tool_can_phien() {
    TestDatabase::run(async |test| {
        let (app, session, _) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["auth.roles.read"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let client = app.mcp(tokens["access_token"].as_str().unwrap()).await.unwrap();
        let names: Vec<String> = client
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert!(names.contains(&"auth.list_my_role_activations".to_owned()), "{names:?}");
        for hidden in [
            "auth.activate_role",
            "auth.end_my_role_activation",
            "auth.resend_email_verification",
            "auth.mark_emergency_account",
            "auth.revoke_oauth_grant",
        ] {
            assert!(!names.contains(&hidden.to_owned()), "{hidden}: {names:?}");
        }
    })
    .await
    .unwrap();
}

/// `auth.oauth_grants.read` là dữ liệu nhạy cảm (ai dùng client nào, lần dùng cuối): trao cho client cần xác nhận
/// lại danh tính, như mọi permission `sensitive_data`.
#[tokio::test]
async fn trao_quyen_doc_grant_cho_client_can_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let registration = json!({"redirect_uris": [REDIRECT], "client_name": "Test client"});
        let (_, _, client) = call(&app, "POST", "/oauth/register", None, Some(registration)).await;
        let client_id = client["client_id"].as_str().unwrap().to_owned();
        let token = request_token(&app, &client_id, REDIRECT).await;
        let (status, _, request) =
            call(&app, "GET", &format!("/oauth/requests/{token}"), Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{request}");
        let approve = format!("/oauth/requests/{token}/approve");
        let decision = json!({"permissions": ["auth.oauth_grants.read"]});
        let (status, _, problem) =
            call(&app, "POST", &approve, Some(&session), Some(decision)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert!(
            problem["errors"].as_array().unwrap().iter().any(|error| error["code"] == "required"),
            "{problem}"
        );
    })
    .await
    .unwrap();
}

/// Token OAuth của người duyệt còn đủ quyền sửa được tài khoản người khác qua MCP: bước xét lại lúc ghi so đúng phạm vi của
/// token, không từ chối nhầm (`auth.access_changed`).
#[tokio::test]
async fn token_oauth_con_du_quyen_sua_duoc_tai_khoan() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, code) = approved_code(&app, &session, &["auth.roles.read"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        // Quyền này lúc duyệt đòi xác nhận lại; bài này chỉ cần một token mang nó.
        let write = services.tenant.db().begin_write().await.unwrap();
        let scope = write.update::<GrantRow>().set(GrantRow::SCOPE, "auth.users.manage".to_owned());
        assert_eq!(scope.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
        let bob = crate::testing::person(&services, &services.tenant, "bob@example.com").await;
        let access = tokens["access_token"].as_str().unwrap();
        let client = app.mcp(access).await.unwrap();
        let input = json!({"id": bob, "name": "Bobby"});
        let answer = client.call_tool(tool("auth.update_user", input)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
    })
    .await
    .unwrap();
}
