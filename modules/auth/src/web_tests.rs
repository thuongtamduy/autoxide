//! Yêu cầu của giao diện (PR #68 của web): tên nút trong `GET /me/memberships`, phần `auth` của
//! `GET /kernel/client-config`. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_organizations::api::{EffectiveSetting, OrgDirectory, Unit};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

/// Cây tổ chức giả: mọi nút là cửa hàng "Store 1". Đếm số lần tra TỪNG nút (đường N+1).
#[derive(Default)]
struct Stores {
    one_by_one: std::sync::atomic::AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl OrgDirectory for Stores {
    async fn unit(&self, _: &TenantContext, id: OrgId) -> Result<Option<Unit>, Error> {
        self.one_by_one.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Some(Unit::new(id, None, "store", "Store 1")))
    }
    async fn units(&self, _: &TenantContext, ids: &[OrgId]) -> Result<Vec<Unit>, Error> {
        Ok(ids.iter().map(|id| Unit::new(*id, None, "store", "Store 1")).collect())
    }
    async fn root(&self, _: &TenantContext) -> Result<Unit, Error> {
        Err(Error::internal("not used"))
    }
    async fn ancestors(&self, _: &TenantContext, _: OrgId) -> Result<Vec<Unit>, Error> {
        Ok(Vec::new())
    }
    async fn is_within(&self, _: &TenantContext, _: OrgId, _: OrgId) -> Result<bool, Error> {
        Ok(false)
    }
    async fn setting(
        &self,
        _: &TenantContext,
        _: OrgId,
        _: &str,
    ) -> Result<Option<EffectiveSetting>, Error> {
        Ok(None)
    }
}

/// Người chỉ có membership ở một cửa hàng (không có quyền xem cây) vẫn thấy tên cửa hàng; trang
/// đăng nhập biết máy chủ cho đăng nhập bằng link.
#[tokio::test]
async fn ten_nut_trong_membership_cua_toi_va_client_config() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let stores = Arc::new(Stores::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_LOGIN_LINK", "true")
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn OrgDirectory>(stores.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = &services.tenant;
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        let store = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&write, DEFAULT_TENANT, store, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let input = NewUser {
            email: "clerk@example.com".to_owned(),
            name: "Clerk".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let clerk = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "clerk".to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: Vec::new(),
        };
        let role = services.roles.create(tenant, Actor::system(), role).await.unwrap();
        let everything = Principal::with_all_permissions(Uuid::now_v7());
        let wanted = vec![(store.as_uuid(), vec![role.id])];
        services.roles.set_memberships(tenant, &everything, clerk, wanted).await.unwrap();
        let body = json!({"email": "clerk@example.com", "password": PASSWORD});
        let login = app.post("/api/v1/auth/login").json(body).send().await.unwrap();
        assert_eq!(login.status_code(), StatusCode::OK, "{}", login.text());
        let token = login.json()["data"]["access_token"].as_str().unwrap().to_owned();

        let mine = app.get("/api/v1/auth/me/memberships").token(&token).send().await.unwrap();
        assert_eq!(mine.status_code(), StatusCode::OK, "{}", mine.text());
        assert_eq!(mine.json()["data"][0]["org_name"], "Store 1", "{}", mine.text());
        assert_eq!(mine.json()["data"][0]["org_unit_type"], "store");
        // Tên nút của cả trang tra một lần theo lô, không một câu mỗi nút.
        assert_eq!(stores.one_by_one.load(std::sync::atomic::Ordering::SeqCst), 0);

        let config = app.get("/api/v1/kernel/client-config").send().await.unwrap();
        assert_eq!(
            config.json()["data"]["auth"],
            json!({"login_link": true, "passkeys": false, "passkey_rp_id": "", "self_registration": false, "support_access_max_hours": 8, "antispam": false}),
            "{}",
            config.text()
        );
    })
    .await
    .unwrap();
}

/// Agent không tự đổi quyền của người khác: thay membership hay sửa permission của
/// role chờ người duyệt (202) qua REST; tool MCP tương ứng trả `approval_required`.
#[tokio::test]
async fn agent_doi_quyen_nguoi_khac_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let robot = Principal::new(
            Uuid::from_u128(7),
            [
                "auth.roles.manage",
                "auth.invitations.manage",
                "auth.scim.manage",
                "auth.delegations.manage",
                "auth.support.grant",
                "auth.guardrails.manage",
                "auth.users.manage",
                "auth.end_users.manage",
                "auth.service_accounts.manage",
            ]
            .map(str::to_owned),
        )
        .via_api_key(Uuid::from_u128(70))
        .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let branch = OrgId::from_uuid(Uuid::from_u128(0xb4a));
        let app = TestApp::builder(test)
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn OrgDirectory>(Arc::new(Stores::default()))
            .principal("robot", robot)
            .member("branch", 71, branch, &[("auth.end_users.manage", Scope::Tenant)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let user = Uuid::now_v7();
        let id = Uuid::now_v7();
        // Mọi lệnh cấp quyền (role, trần quyền, nhà cung cấp đăng nhập, mật khẩu đầu tiên): agent nhận 202 trước khi
        // handler chạy, nên thân chỉ cần là JSON.
        for (method, path) in [
            ("PUT", format!("/api/v1/auth/users/{user}/memberships")),
            ("PUT", format!("/api/v1/auth/roles/{id}")),
            ("POST", "/api/v1/auth/invitations".to_owned()),
            ("POST", "/api/v1/auth/scim/group-mappings".to_owned()),
            ("POST", format!("/api/v1/auth/scim/groups/{id}/members/{user}/approve")),
            ("POST", "/api/v1/auth/delegations".to_owned()),
            ("POST", "/api/v1/auth/support-grants".to_owned()),
            ("PUT", format!("/api/v1/auth/guardrails/{id}")),
            ("PUT", format!("/api/v1/auth/users/{user}/password")),
            ("DELETE", format!("/api/v1/auth/end-users/{user}")),
        ] {
            let body = json!({});
            let request = match method {
                "PUT" => app.put(&path),
                "PATCH" => app.patch(&path),
                "DELETE" => app.request(Method::DELETE, &path),
                _ => app.post(&path),
            };
            // Sửa role nhận `If-Match`: agent phải nêu phiên bản mà người duyệt sẽ xem.
            let request = if path.contains("/roles/") {
                request.header("If-Match", "\"1\"")
            } else {
                request
            };
            let answer = request
                .token("robot")
                .header("Idempotency-Key", &Uuid::now_v7().to_string())
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(
                answer.status_code(),
                StatusCode::ACCEPTED,
                "{method} {path}: {}",
                answer.text()
            );
        }
        // Quyền chỉ ở một nhánh: không xoá được người dùng cuối, vì họ là của cả khách.
        let path = format!("/api/v1/auth/end-users/{user}");
        let refused = app.request(Method::DELETE, &path).token("branch").send().await.unwrap();
        assert_eq!(refused.json()["code"], "org_out_of_scope", "{}", refused.text());
        let agent = app.mcp("robot").await.unwrap();
        for (tool, arguments) in [
            ("auth.set_memberships", json!({"user_id": user, "memberships": []})),
            (
                "auth.replace_role",
                json!({"id": Uuid::now_v7(), "name": "x", "description": "", "permissions": []}),
            ),
            ("auth.create_invitation", json!({"email": "x@example.com", "role_ids": []})),
            ("auth.delete_user", json!({"id": user})),
            ("auth.delete_end_user", json!({"id": user})),
            ("auth.delete_service_account", json!({"id": id})),
            ("auth.set_guardrail", json!({"tenant_id": id, "max_permissions": []})),
        ] {
            let refused = agent.call_tool(autoxide_testkit::tool(tool, arguments)).await.unwrap();
            assert_eq!(refused.structured_content.unwrap()["code"], "approval_required", "{tool}");
        }
        agent.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
