//! Tool MCP quản trị của `auth` (người dùng, passkey, người dùng cuối, API key, tài khoản dịch vụ, OIDC, lời mời,
//! SCIM) gọi qua app thật bằng `McpClient`: thành công, thiếu permission bị từ chối. Cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::{CallToolResult, McpClient};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app, bearer, bearer_home, call};
use crate::passkey::testing::SoftAuthenticator;
use crate::scim::tests::{scim, setup, user_body};
use crate::testing::Services;
use crate::user::NewUser;

/// Quản trị viên `boss@example.com` (role `admin`): header `Authorization` của phiên và client MCP của nó.
pub(crate) async fn boss(app: &TestApp, services: &Services) -> (String, McpClient) {
    let input = NewUser {
        email: "boss@example.com".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&services.tenant, Actor::system(), input, true).await.unwrap();
    let session = bearer_home(app, "boss@example.com", PASSWORD).await;
    let client = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
    (session, client)
}

/// Kết quả thành công của tool `name`: nội dung có cấu trúc.
pub(crate) async fn run(client: &McpClient, name: &str, input: Value) -> Value {
    let answer = client.call_tool(tool(name, input)).await.unwrap();
    assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
    answer.structured_content.unwrap()
}

/// Mã lỗi `code` của một lần gọi bị từ chối.
pub(crate) fn refused(answer: &CallToolResult) -> String {
    assert_eq!(answer.is_error, Some(true), "{answer:?}");
    answer.structured_content.as_ref().unwrap()["code"].as_str().unwrap().to_owned()
}

/// `ada` (không role) đăng ký một passkey; trả id.
pub(super) async fn add_passkey(app: &TestApp, session: &str, seed: u8) -> String {
    let mut phone = SoftAuthenticator::new(seed);
    let body = json!({"current_password": PASSWORD});
    let (status, _, started) =
        call(app, "POST", "/me/passkeys/registration", Some(session), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let body = json!({
        "ceremony_id": started["data"]["ceremony_id"],
        "name": format!("phone {seed}"),
        "credential": phone.register(&started["data"]["options"]),
    });
    let (status, _, added) = call(app, "POST", "/me/passkeys", Some(session), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    added["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn tool_quan_tri_nguoi_dung_passkey_va_nguoi_dung_cuoi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (_, client) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let ada_session = bearer(&app, "ada@example.com", PASSWORD).await;
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;

        let got = run(&client, "auth.get_user", json!({"id": ada})).await;
        assert_eq!(got["data"]["name"], "Ada");

        // Passkey: xem, gỡ từng cái, rồi gỡ hết.
        let first = add_passkey(&app, &ada_session, 1).await;
        let listed = run(&client, "auth.list_user_passkeys", json!({"id": ada})).await;
        assert_eq!(listed["data"][0]["id"], json!(first));
        assert!(listed["pagination"].is_object(), "{listed}");
        run(&client, "auth.remove_user_passkey", json!({"id": ada, "passkey_id": first})).await;
        let listed = run(&client, "auth.list_user_passkeys", json!({"id": ada})).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        add_passkey(&app, &ada_session, 2).await;
        add_passkey(&app, &ada_session, 3).await;
        let listed =
            run(&client, "auth.list_user_passkeys", json!({"id": ada, "count": true})).await;
        assert_eq!(listed["pagination"]["total"], 2, "{listed}");
        run(&client, "auth.remove_user_passkeys", json!({"id": ada})).await;
        let listed = run(&client, "auth.list_user_passkeys", json!({"id": ada})).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");

        // Đăng xuất khỏi mọi nơi: phiên của ada hết hiệu lực.
        let ended = run(&client, "auth.end_user_sessions", json!({"id": ada})).await;
        assert!(ended["data"]["ended"].as_u64().unwrap() >= 1, "{ended}");
        let (status, _, _) = call(&app, "GET", "/me", Some(&ada_session), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let emergency = run(&client, "auth.list_emergency_accounts", json!({})).await;
        assert!(emergency["data"].is_array(), "{emergency}");

        // Người dùng cuối.
        let ann = NewUser { email: "ann@example.com".into(), name: "Ann".into(), password: None };
        let ann = services.users.create_end_user(&tenant, Actor::system(), ann).await.unwrap().id;
        let listed = run(&client, "auth.list_end_users", json!({"q": "ann", "count": true})).await;
        assert_eq!(listed["data"][0]["id"], json!(ann));
        assert_eq!(listed["pagination"]["total"], 1, "{listed}");
        let got = run(&client, "auth.get_end_user", json!({"id": ann})).await;
        assert_eq!(got["data"]["name"], "Ann");
        let changed = json!({"id": ann, "name": "Ann B", "disabled": true});
        let changed = run(&client, "auth.update_end_user", changed).await;
        assert_eq!(changed["data"]["name"], "Ann B");
        assert!(changed["data"]["disabled_at"].is_string(), "{changed}");
        // Người dùng cuối không phải nhân sự: `get_user` không thấy.
        let answer = client.call_tool(tool("auth.get_user", json!({"id": ann}))).await.unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");

        // Xoá người dùng (phiên của người, không chờ duyệt).
        let bob = NewUser { email: "bob@example.com".into(), name: "Bob".into(), password: None };
        let bob = services.users.create(&tenant, Actor::system(), bob).await.unwrap().id;
        run(&client, "auth.delete_user", json!({"id": bob})).await;
        let answer = client.call_tool(tool("auth.get_user", json!({"id": bob}))).await.unwrap();
        assert_eq!(refused(&answer), "auth.user_not_found");
    })
    .await
    .unwrap();
}

/// Người không có role nào: các tool quản trị không hiện cho họ và không gọi được.
#[tokio::test]
async fn tool_quan_tri_tu_choi_khi_thieu_permission() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        boss(&app, &services).await;
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;
        let client = app.mcp(ada.trim_start_matches("Bearer ")).await.unwrap();
        let someone = Uuid::now_v7();
        let id = json!({"id": someone});
        let cases = [
            ("auth.get_user", id.clone()),
            ("auth.delete_user", id.clone()),
            ("auth.end_user_sessions", id.clone()),
            ("auth.list_user_passkeys", id.clone()),
            ("auth.remove_user_passkeys", id.clone()),
            ("auth.list_end_users", json!({})),
            ("auth.update_end_user", id.clone()),
            ("auth.delete_end_user", id.clone()),
            ("auth.list_all_api_keys", json!({})),
            ("auth.revoke_any_api_key", id.clone()),
            ("auth.delete_service_account", id.clone()),
            ("auth.list_scim_tokens", json!({})),
            ("auth.list_scim_groups", json!({})),
            ("auth.list_scim_group_mappings", json!({})),
            ("auth.revoke_scim_token", id.clone()),
            ("auth.list_guardrails", json!({})),
            ("auth.list_child_tenants", json!({})),
            ("auth.revoke_delegation", id.clone()),
            ("auth.resend_invitation", id.clone()),
            ("auth.list_role_activations", json!({})),
            ("auth.mark_emergency_account", id.clone()),
            ("auth.unmark_emergency_account", id.clone()),
            ("auth.resend_user_email_verification", id.clone()),
            ("auth.list_oauth_grants", json!({})),
            ("auth.revoke_oauth_grant", id.clone()),
        ];
        for (name, input) in cases {
            // Tool người gọi không đủ permission không hiện trong `tools/list`: gọi tên đó là "không có tool".
            let error = client.call_tool(tool(name, input)).await.unwrap_err();
            assert!(error.to_string().contains("Unknown tool"), "{name}: {error}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_quan_tri_api_key_tai_khoan_dich_vu_oidc_va_loi_moi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;

        // API key của người khác: liệt kê, lọc sai bị từ chối, thu hồi.
        let body = json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, made) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let key = made["data"]["id"].as_str().unwrap().to_owned();
        let listed = run(&client, "auth.list_all_api_keys", json!({"status": "active"})).await;
        assert_eq!(listed["data"][0]["id"], json!(key), "{listed}");
        let answer = client
            .call_tool(tool("auth.list_all_api_keys", json!({"status": "bogus"})))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        run(&client, "auth.revoke_any_api_key", json!({"id": key})).await;
        let listed = run(&client, "auth.list_all_api_keys", json!({"status": "active"})).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");

        // Tài khoản dịch vụ: key của nó, rồi xoá.
        let made = run(&client, "auth.create_service_account", json!({"name": "sync"})).await;
        let account = made["data"]["id"].as_str().unwrap().to_owned();
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "worker".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
        };
        let role = services.roles.create(&services.tenant, Actor::system(), role).await.unwrap().id;
        let root = services.tenant.id().as_uuid();
        let body = json!({"memberships": [{"org_id": root, "role_ids": [role]}]});
        let path = format!("/users/{account}/memberships");
        let (status, _, given) = call(&app, "PUT", &path, Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{given}");
        let path = format!("/service-accounts/{account}/api-keys");
        let body = json!({"name": "prod", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, key) = call(&app, "POST", &path, Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let listed =
            run(&client, "auth.list_service_account_api_keys", json!({"id": account})).await;
        assert_eq!(listed["data"][0]["id"], key["data"]["id"], "{listed}");
        assert!(listed["data"][0].get("key").is_none(), "{listed}");
        run(&client, "auth.delete_service_account", json!({"id": account})).await;
        let answer = client
            .call_tool(tool("auth.get_service_account", json!({"id": account})))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");

        // Nhà cung cấp đăng nhập.
        let provider = json!({"slug": "corp", "kind": "oidc", "name": "Corp", "client_id": "x",
                              "issuer": "https://idp.example.com", "redirect_uris": ["https://app.example.com/cb"]});
        let made = run(&client, "auth.create_oidc_provider", provider).await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let got = run(&client, "auth.get_oidc_provider", json!({"id": id})).await;
        assert_eq!(got["data"]["slug"], "corp");

        // Lời mời: gửi lại cho cái đang chờ.
        let invite = json!({"email": "new@example.com", "role_ids": []});
        let made = run(&client, "auth.create_invitation", invite).await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let again = run(&client, "auth.resend_invitation", json!({"id": id})).await;
        assert_eq!(again["data"]["id"], json!(id));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_quan_tri_scim() {
    TestDatabase::run(async |test| {
        let (app, services, admin, token) = setup(test).await;
        let client = app.mcp(admin.trim_start_matches("Bearer ")).await.unwrap();
        let (_, _, role) = call(
            &app,
            "POST",
            "/roles",
            Some(&admin),
            Some(json!({"name": "editor", "permissions": ["notes.write"]})),
        )
        .await;
        let role = role["data"]["id"].as_str().unwrap().to_owned();
        let (status, member) =
            scim(&app, "POST", "/Users", &token, Some(user_body("a@example.com", "a"))).await;
        assert_eq!(status, StatusCode::CREATED, "{member}");
        let member = member["id"].as_str().unwrap().to_owned();
        let group = json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "displayName": "Editors",
            "members": [{"value": member}],
        });
        let (status, group) = scim(&app, "POST", "/Groups", &token, Some(group)).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        let group = group["id"].as_str().unwrap().to_owned();

        let groups = run(&client, "auth.list_scim_groups", json!({})).await;
        assert_eq!(groups["data"][0]["id"], json!(group));
        assert_eq!(groups["data"][0]["members"], 1, "{groups}");

        let root = services.tenant.id().as_uuid();
        let rule = json!({"group_id": group, "org_id": root, "role_id": role});
        let made = run(&client, "auth.create_scim_group_mapping", rule).await;
        assert_eq!(made["data"]["granted_user_ids"], json!([member]), "{made}");
        let mapping = made["data"]["id"].as_str().unwrap().to_owned();
        let mappings = run(&client, "auth.list_scim_group_mappings", json!({})).await;
        assert_eq!(mappings["data"][0]["id"], json!(mapping));

        let approve = json!({"group_id": group, "user_id": member, "email": "a@example.com"});
        let approved = run(&client, "auth.approve_scim_group_member", approve).await;
        assert_eq!(approved["data"]["synced"], true, "{approved}");

        run(&client, "auth.delete_scim_group_mapping", json!({"id": mapping})).await;
        let mappings = run(&client, "auth.list_scim_group_mappings", json!({})).await;
        assert!(mappings["data"].as_array().unwrap().is_empty(), "{mappings}");

        let tokens = run(&client, "auth.list_scim_tokens", json!({})).await;
        assert_eq!(tokens["data"][0]["creator_status"], "active", "{tokens}");
        assert!(tokens["data"][0].get("token_secret").is_none(), "{tokens}");
        let token_id = tokens["data"][0]["id"].as_str().unwrap().to_owned();
        run(&client, "auth.revoke_scim_token", json!({"id": token_id})).await;
        let (status, _) = scim(&app, "GET", "/Groups", &token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Người gọi có `auth.users.manage` nhưng ít quyền hơn người đích (quản trị viên): mọi tool tác động lên người đó bị
/// từ chối `auth.target_has_more_permissions`; id của khách khác thì 404.
#[tokio::test]
async fn tool_quan_tri_khong_tac_dong_len_nguoi_quyen_cao_hon_hay_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, _) = boss(&app, &services).await;
        let tenant = services.tenant.clone();
        let boss_id = services.users.find_by_email(&tenant, "boss@example.com").await.unwrap().unwrap().id;
        // Khoá API của quản trị viên, để thử `revoke_any_api_key` lên key của người quyền cao hơn.
        let body = json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, made) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let key = made["data"]["id"].as_str().unwrap().to_owned();

        // Người quản lý hạn chế: chỉ có ba permission, không phải admin.
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "manager".to_owned(),
            description: String::new(),
            permissions: ["auth.users.manage", "auth.passkeys.manage", "auth.api_keys.manage"]
                .map(str::to_owned)
                .to_vec(),
        };
        let role = services.roles.create(&tenant, Actor::system(), role).await.unwrap().id;
        let low = NewUser { email: "low@example.com".into(), name: "Low".into(), password: Some(PASSWORD.into()) };
        let low = services.users.create(&tenant, Actor::system(), low).await.unwrap().id;
        services.roles.set_user_roles(&tenant, Actor::system(), low, vec![role]).await.unwrap();
        let token = bearer(&app, "low@example.com", PASSWORD).await;
        let client = app.mcp(token.trim_start_matches("Bearer ")).await.unwrap();

        let id = json!({"id": boss_id});
        for (name, input) in [
            ("auth.delete_user", id.clone()),
            ("auth.end_user_sessions", id.clone()),
            ("auth.remove_user_passkeys", id.clone()),
            ("auth.remove_user_passkey", json!({"id": boss_id, "passkey_id": Uuid::now_v7()})),
            ("auth.revoke_any_api_key", json!({"id": key})),
        ] {
            let answer = client.call_tool(tool(name, input)).await.unwrap();
            assert_eq!(refused(&answer), "auth.target_has_more_permissions", "{name}");
        }

        // Người của khách khác: với khách này là không tồn tại.
        let other = autoxide_kernel::tenancy::TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "shop-b",
            "Shop B",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            services.database.clone(),
        );
        let theirs = NewUser { email: "x@example.com".into(), name: "X".into(), password: None };
        let theirs = services.users.create(&other, Actor::system(), theirs).await.unwrap().id;
        let theirs_end = NewUser { email: "y@example.com".into(), name: "Y".into(), password: None };
        let theirs_end = services.users.create_end_user(&other, Actor::system(), theirs_end).await.unwrap().id;
        let admin = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
        for (name, input) in [
            ("auth.get_user", json!({"id": theirs})),
            ("auth.delete_user", json!({"id": theirs})),
            ("auth.end_user_sessions", json!({"id": theirs})),
            ("auth.remove_user_passkeys", json!({"id": theirs})),
            ("auth.get_end_user", json!({"id": theirs_end})),
            ("auth.update_end_user", json!({"id": theirs_end, "name": "Z"})),
        ] {
            let answer = admin.call_tool(tool(name, input)).await.unwrap();
            assert!(refused(&answer).ends_with("not_found"), "{name}: {answer:?}");
        }
    })
    .await
    .unwrap();
}
