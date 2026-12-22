//! Test của tool MCP `auth` gọi thẳng `Tool::call` (dựng `HttpState` bằng tay).

use super::*;
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};

use crate::user::NewUser;

fn state(services: &crate::testing::Services) -> Arc<HttpState> {
    let guardrails = crate::testing::guardrails(services);
    Arc::new(HttpState {
        oauth: None,
        oidc: Arc::new(crate::oidc::OidcService {
            enabled: false,
            providers: crate::oidc::ProviderService {
                secrets: autoxide_kernel::secret::SecretKey::new(services.database.clone(), None),
                outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
                catalog: services.roles.catalog().clone(),
            },
            client: crate::oidc::OidcClient::new(false).unwrap(),
            users: services.users.clone(),
            roles: services.roles.clone(),
            guardrails: guardrails.clone(),
            sessions: services.sessions.clone(),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            secrets: autoxide_kernel::secret::SecretKey::new(services.database.clone(), None),
            tenants: autoxide_testkit::tenant_directory(
                &services.database,
                &crate::testing::manifest(),
            ),
            orgs: None,
            entitlements: Default::default(),
            self_registration: false,
        }),
        scim: Arc::new(crate::scim::ScimService {
            tenants: autoxide_testkit::tenant_directory(
                &services.database,
                &crate::testing::manifest(),
            ),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            entitlements: Default::default(),
            users: services.users.clone(),
            roles: services.roles.clone(),
            guardrails: guardrails.clone(),
        }),
        sessions: services.sessions.clone(),
        users: services.users.clone(),
        roles: services.roles.clone(),
        api_keys: services.api_keys.clone(),
        mfa: services.mfa.clone(),
        resets: services.resets.clone(),
        verifications: services.verifications.clone(),
        passkeys: services.passkeys.clone(),
        phones: Arc::new(crate::testing::phone_service(services, None, None)),
        identities: Arc::new(crate::testing::identity_service(services)),
        reauth: services.reauth.clone(),
        orgs: None,
        support: Arc::new(crate::support::SupportService {
            tenants: autoxide_testkit::tenant_directory(
                &services.database,
                &crate::testing::manifest(),
            ),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            max_hours: 8,
            catalog: services.roles.catalog().clone(),
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            mfa_policy: Default::default(),
        }),
        view_as: Arc::new(crate::view_as::ViewAsService {
            roles: services.roles.clone(),
            sessions: services.sessions.clone(),
            guardrails: guardrails.clone(),
            support: Arc::new(crate::support::SupportService {
                tenants: autoxide_testkit::tenant_directory(
                    &services.database,
                    &crate::testing::manifest(),
                ),
                outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
                max_hours: 8,
                catalog: services.roles.catalog().clone(),
                jobs: autoxide_kernel::job::JobQueue::new("auth"),
                mfa_policy: Default::default(),
            }),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        }),
        invitations: Arc::new(crate::invitation::Invitations {
            users: services.users.clone(),
            roles: services.roles.clone(),
            guardrails: guardrails.clone(),
            sessions: services.sessions.clone(),
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            mailer: services.mails.clone(),
            translations: autoxide_kernel::i18n::Translations::default(),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            tenants: autoxide_testkit::tenant_directory(
                &services.database,
                &crate::testing::manifest(),
            ),
            links: Default::default(),
            url: None,
            days: 7,
            entitlements: Default::default(),
            forms: Default::default(),
        }),
        login_links: Arc::new(crate::login_link::LoginLinks {
            enabled: false,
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
        }),
        delegations: Arc::new(crate::delegation::DelegationService {
            tenants: autoxide_testkit::tenant_directory(
                &services.database,
                &crate::testing::manifest(),
            ),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            catalog: services.roles.catalog().clone(),
            mfa_policy: Default::default(),
        }),
        guardrails,
        personal_data: services.personal_data.clone(),
        self_registration: false,
        forms: Default::default(),
        country_header: None,
    })
}

async fn call(
    tools: &[Tool],
    tenant: &TenantContext,
    name: &str,
    principal: Principal,
    input: Value,
) -> Result<Value, Error> {
    let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
    assert!(tool.allows(&principal), "`{name}` is not allowed");
    tool.call(tenant.clone(), principal, input).await
}

#[tokio::test]
async fn tool_goi_cung_service_voi_rest() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let ada = NewUser { email: "ada@example.com".into(), name: "Ada".into(), password: None };
        let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
        let tenant = services.tenant.clone();
        let tools = all(&state(&services));
        let admin = Principal::with_all_permissions(ada.id);
        let nobody = Principal::new(ada.id, []);

        let me = call(&tools, &tenant, "whoami", nobody.clone(), Value::Null).await.unwrap();
        assert_eq!(
            (me["email"].as_str(), me["all_permissions"].as_bool()),
            (Some("ada@example.com"), Some(false))
        );
        // Tool cần permission: người không có thì không được thấy.
        let guarded = ["list_permissions", "list_users", "update_user"];
        for name in guarded {
            let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
            assert!(!tool.allows(&nobody), "{name}");
        }

        let catalog =
            call(&tools, &tenant, "list_permissions", admin.clone(), json!({})).await.unwrap();
        assert!(
            catalog["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == "auth.users.read")
        );
        let page =
            call(&tools, &tenant, "list_users", admin.clone(), json!({"limit": 1})).await.unwrap();
        assert_eq!(page["data"][0]["email"], "ada@example.com");
        assert!(page["pagination"].is_object());
        let found = json!({"search": "ADA@"});
        let page = call(&tools, &tenant, "list_users", admin.clone(), found).await.unwrap();
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
        let none = json!({"search": "nobody"});
        let page = call(&tools, &tenant, "list_users", admin.clone(), none).await.unwrap();
        assert_eq!(page["data"], json!([]));
        let bad =
            call(&tools, &tenant, "list_users", admin.clone(), json!({"order": "sideways"})).await;
        assert_eq!(bad.unwrap_err().code(), "validation_failed");

        let input = json!({"id": ada.id, "name": "Ada Lovelace"});
        let changed = call(&tools, &tenant, "update_user", admin.clone(), input).await.unwrap();
        assert_eq!(changed["name"], "Ada Lovelace");
        let input = json!({"id": ada.id, "name": ""});
        let invalid = call(&tools, &tenant, "update_user", admin.clone(), input).await.unwrap_err();
        assert_eq!(invalid.code(), "validation_failed");
        let input = json!({"id": Uuid::now_v7(), "name": "Ghost"});
        let missing = call(&tools, &tenant, "update_user", admin, input).await.unwrap_err();
        assert_eq!(missing.code(), "auth.user_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_role_va_api_key_dung_service_cua_rest() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let password = "correct horse battery staple".to_owned();
        let ada = NewUser {
            email: "ada@example.com".into(),
            name: "Ada".into(),
            password: Some(password.clone()),
        };
        let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
        let tenant = services.tenant.clone();
        let tools = all(&state(&services));
        let admin = Principal::with_all_permissions(ada.id);
        let reader = Principal::new(ada.id, ["auth.roles.read".to_owned()]);

        for name in ["create_role", "replace_role", "delete_role", "set_user_roles"] {
            let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
            assert!(!tool.allows(&reader), "{name}");
        }
        let input = json!({"name": "editor", "permissions": ["auth.users.read"]});
        let role = call(&tools, &tenant, "create_role", admin.clone(), input).await.unwrap();
        assert_eq!(role["permissions"], json!(["auth.users.read"]));
        let id = role["id"].clone();
        let input = json!({"id": id, "name": "editor", "permissions": []});
        let replaced = call(&tools, &tenant, "replace_role", admin.clone(), input).await.unwrap();
        assert_eq!(replaced["permissions"], json!([]));
        let page = call(&tools, &tenant, "list_roles", reader.clone(), json!({})).await.unwrap();
        assert!(page["data"].as_array().unwrap().iter().any(|role| role["name"] == "editor"));
        // Người gán khác ada (tự gán thì quyền lâu dài của ada đọc lại từ database — ada chưa có role nào).
        let operator = Principal::with_all_permissions(Uuid::now_v7());
        let input = json!({"user_id": ada.id, "role_ids": [id]});
        let set = call(&tools, &tenant, "set_user_roles", operator, input).await.unwrap();
        assert_eq!(set[0]["name"], "editor");
        let of_user = json!({"id": ada.id});
        let roles = call(&tools, &tenant, "get_user_roles", admin.clone(), of_user).await.unwrap();
        assert_eq!(roles["data"].as_array().unwrap().len(), 1);
        assert!(roles["pagination"]["next_cursor"].is_null());

        // API key: cần mật khẩu như REST; key không tạo được key.
        let input = json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": "nope"});
        let wrong = call(&tools, &tenant, "create_api_key", admin.clone(), input).await.unwrap_err();
        assert_eq!(wrong.code(), "auth.wrong_password");
        let input = json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": password});
        let created = call(&tools, &tenant, "create_api_key", admin.clone(), input.clone()).await.unwrap();
        assert!(created["key"].as_str().unwrap().starts_with("axk1_"));
        // Kết quả có secret: response MCP mang `Cache-Control: no-store`.
        assert!(tools.iter().any(|tool| tool.name() == "create_api_key" && tool.is_secret()));
        let key_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        // Gọi bằng API key: tool ẩn hẳn (`not_for_api_keys`); gọi thẳng vẫn bị service từ chối như REST.
        let via_key = admin.clone().via_api_key(key_id);
        let tool = tools.iter().find(|tool| tool.name() == "create_api_key").unwrap();
        assert!(!tool.allows(&via_key));
        let refused = tool.call(tenant.clone(), via_key, input).await.unwrap_err();
        assert_eq!(refused.code(), "auth.api_key_cannot_create_keys");
        let keys = call(&tools, &tenant, "list_api_keys", admin.clone(), json!({})).await.unwrap();
        assert!(keys["data"][0].get("key").is_none());
        let revoked = call(&tools, &tenant, "revoke_api_key", admin.clone(), json!({"id": key_id})).await;
        assert_eq!(revoked.unwrap()["revoked"], key_id.to_string());

        let deleted = call(&tools, &tenant, "delete_role", admin, json!({"id": id})).await.unwrap();
        assert_eq!(deleted["deleted"], id);
    })
    .await
    .unwrap();
}

/// Tool `create_api_key` chặn tài khoản tự đăng ký chưa xác minh email như REST (cùng service).
#[tokio::test]
async fn tool_tao_api_key_chan_tai_khoan_chua_xac_minh() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let password = "correct horse battery staple".to_owned();
        let ada = NewUser {
            email: "ada@example.com".into(),
            name: "Ada".into(),
            password: Some(password.clone()),
        };
        let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        crate::pending_registration::mark_pending_in(&transaction, &tenant, ada.id).await.unwrap();
        transaction.commit().await.unwrap();
        let tools = all(&state(&services));
        let admin = Principal::with_all_permissions(ada.id);
        let input = json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": password});
        let refused = call(&tools, &tenant, "create_api_key", admin, input).await.unwrap_err();
        assert_eq!(refused.code(), "auth.email_verification_required");
    })
    .await
    .unwrap();
}

/// Tool `auth` trả câu chữ theo `Accept-Language` của lời gọi MCP, như REST cùng việc: client nói `vi` thì mô tả
/// permission là tiếng Việt, không nói thì tiếng Anh.
#[tokio::test]
async fn tool_tra_loi_theo_ngon_ngu_nguoi_goi() {
    TestDatabase::run(async |test| {
        use crate::api::{Accounts, NewAccount};
        use crate::http::test_support::{PASSWORD, app, bearer};
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let token = bearer(&app, "root@example.com", PASSWORD).await;
        let token = token.trim_start_matches("Bearer ");
        let describe = async |client: &autoxide_testkit::mcp::McpClient| {
            let input = json!({"limit": 200});
            let answer = client
                .call_tool(autoxide_testkit::tool("auth.list_permissions", input))
                .await
                .unwrap();
            let page = answer.structured_content.unwrap();
            let item = page["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == "auth.roles.read")
                .cloned();
            item.unwrap()["description"].as_str().unwrap().to_owned()
        };
        let english = app.mcp(token).await.unwrap();
        assert!(describe(&english).await.starts_with("See roles"));
        let vietnamese = app.mcp(token).await.unwrap().with_header("accept-language", "vi");
        assert!(describe(&vietnamese).await.starts_with("Xem role"));
    })
    .await
    .unwrap();
}
