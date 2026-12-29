//! Người duyệt lệnh của agent chỉ duyệt được việc chính họ làm được: lệnh của `auth` xét mọi quyền của người gọi (trao quyền,
//! đụng tài khoản người khác), và các luật "không tự làm cho mình" tính cả người duyệt. Cả SQLite và Postgres.
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::{PASSWORD, app, bearer, call, call_with};
use crate::testing::Services;
use crate::user::NewUser;

struct Shop {
    app: TestApp,
    services: Services,
    admin: String,
    root: OrgId,
    a: OrgId,
    b: OrgId,
}

async fn shop(test: &TestDatabase) -> Shop {
    let (app, services) = app(test).await;
    let input = NewUser {
        email: "boss@example.com".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&services.tenant, Actor::system(), input, true).await.unwrap();
    let admin = bearer(&app, "boss@example.com", PASSWORD).await;
    let (a, b) = (OrgId::from_uuid(uuid::Uuid::now_v7()), OrgId::from_uuid(uuid::Uuid::now_v7()));
    let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    Shop { app, services, admin, root, a, b }
}

impl Shop {
    async fn role(&self, name: &str, permissions: &[&str], grants: Value) -> String {
        let body = json!({"name": name, "permissions": permissions, "grants": grants});
        let (status, _, role) =
            call(&self.app, "POST", "/roles", Some(&self.admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        role["data"]["id"].as_str().unwrap().to_owned()
    }

    /// Người `name` giữ `role` ở `org`: id.
    async fn person(&self, name: &str, org: OrgId, role: &str) -> uuid::Uuid {
        let input = NewUser {
            email: format!("{name}@example.com"),
            name: name.to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let id = self
            .services
            .users
            .create(&self.services.tenant, Actor::system(), input)
            .await
            .unwrap()
            .id;
        let body = json!({"memberships": [{"org_id": org.as_uuid(), "role_ids": [role]}]});
        let path = format!("/users/{id}/memberships");
        let (status, _, set) = call(&self.app, "PUT", &path, Some(&self.admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        id
    }

    async fn sign_in(&self, name: &str) -> String {
        bearer(&self.app, &format!("{name}@example.com"), PASSWORD).await
    }

    async fn agent(&self, owner: &str, permissions: &[&str]) -> String {
        let body = json!({"name": "robot", "kind": "agent", "permissions": permissions, "current_password": PASSWORD});
        let (status, _, key) = call(&self.app, "POST", "/api-keys", Some(owner), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        format!("Bearer {}", key["data"]["key"].as_str().unwrap())
    }

    /// Người `approver` tự làm `method path` → `alone`; duyệt cho agent rồi agent gửi lại → `through`.
    async fn both_ways(
        &self,
        about: &str,
        agent: &str,
        approver: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, StatusCode, StatusCode) {
        let (_, headers, _) = call(&self.app, "GET", about, Some(&self.admin), None).await;
        let tag = headers["etag"].to_owned();
        let headers = [("authorization", agent), ("if-match", tag.as_str())];
        let (status, _, asked) = call_with(&self.app, method, path, &headers, body.clone()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
        let id = asked["data"]["id"].as_str().unwrap().to_owned();
        let (alone, _, _) = call_with(
            &self.app,
            method,
            path,
            &[("authorization", approver), ("if-match", tag.as_str())],
            body.clone(),
        )
        .await;
        let decided = self
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .header("authorization", approver)
            .send()
            .await
            .unwrap();
        let headers = [
            ("authorization", agent),
            ("if-match", tag.as_str()),
            ("autoxide-approval", id.as_str()),
        ];
        let (through, _, _) = call_with(&self.app, method, path, &headers, body).await;
        (alone, decided.status_code(), through)
    }
}

const LEAD: &str = "auth.users.manage";

/// Trưởng nhánh B không xoá được người của nhánh A, nhưng duyệt cho agent của trưởng nhánh A xoá thì được.
#[tokio::test]
async fn truong_nhanh_khac_khong_duyet_xoa_nguoi_cua_nhanh_nay() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let inviter = json!([{"permission": "auth.invitations.manage", "scope": "subtree"}]);
        let lead = shop.role("lead", &[LEAD], inviter.clone()).await;
        let staff = shop.role("staff", &[], inviter).await;
        shop.person("lead-a", shop.a, &lead).await;
        shop.person("lead-b", shop.b, &lead).await;
        let victim = shop.person("victim", shop.a, &staff).await;
        let agent =
            shop.agent(&shop.sign_in("lead-a").await, &[LEAD, "auth.invitations.manage"]).await;
        let (alone, decided, through) = shop
            .both_ways(
                &format!("/users/{victim}"),
                &agent,
                &shop.sign_in("lead-b").await,
                "DELETE",
                &format!("/users/{victim}"),
                None,
            )
            .await;
        assert_eq!(alone, StatusCode::FORBIDDEN);
        assert_eq!((decided, through), (StatusCode::FORBIDDEN, StatusCode::CONFLICT));
        // Người phủ mọi quyền của agent thì duyệt được.
        let path = format!("/users/{victim}");
        let (alone, decided, through) = shop
            .both_ways(
                &format!("/users/{victim}"),
                &agent,
                &shop.sign_in("lead-a").await,
                "DELETE",
                &path,
                None,
            )
            .await;
        assert_eq!(
            (alone, decided, through),
            (StatusCode::NO_CONTENT, StatusCode::OK, StatusCode::NOT_FOUND)
        );
    })
    .await
    .unwrap();
}

/// Cùng ở gốc: người duyệt chỉ giữ permission khai ở endpoint, không giữ thứ mà lệnh trao đi.
#[tokio::test]
async fn khong_duyet_trao_role_rong_hon_minh() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let hr = shop.role("hr", &["auth.roles.manage"], json!([])).await;
        let strong = shop
            .role("strong", &["auth.support_access.manage", "auth.scim.manage"], json!([]))
            .await;
        let hr_id = shop.person("hr", shop.root, &hr).await;
        let agent = shop
            .agent(
                &shop.admin,
                &["auth.roles.manage", "auth.support_access.manage", "auth.scim.manage"],
            )
            .await;
        let body = json!({"role_ids": [hr, strong]});
        let (alone, decided, through) = shop
            .both_ways(
                &format!("/users/{hr_id}"),
                &agent,
                &shop.sign_in("hr").await,
                "PUT",
                &format!("/users/{hr_id}/roles"),
                Some(body),
            )
            .await;
        assert_eq!(alone, StatusCode::FORBIDDEN);
        assert_eq!((decided, through), (StatusCode::FORBIDDEN, StatusCode::CONFLICT));
    })
    .await
    .unwrap();
}

/// Người đang giữ quyền TẠM (role đủ điều kiện vừa kích hoạt) không duyệt để agent biến nó thành quyền thường trực của
/// chính mình; quản trị viên khác duyệt đúng lệnh đó thì được.
#[tokio::test]
async fn khong_duyet_de_agent_cho_minh_quyen_thuong_truc() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let manager = shop.role("manager", &["auth.roles.manage", "auth.users.read"], json!([])).await;
        let plain = shop.role("plain", &["auth.users.read"], json!([])).await;
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let path = format!("/roles/{manager}/activation");
        let (status, _, set) = call(&shop.app, "PUT", &path, Some(&shop.admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let eve = shop.person("eve", shop.root, &plain).await;
        let root = shop.root.as_uuid();
        let eligible = json!({"memberships": [{"org_id": root, "role_ids": [manager], "eligible_role_ids": [manager]}]});
        let path = format!("/users/{eve}/memberships");
        let (status, _, set) = call(&shop.app, "PUT", &path, Some(&shop.admin), Some(eligible)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let own = shop.sign_in("eve").await;
        let active = json!({"role_id": manager, "org_id": root, "reason": "Fix a broken role", "minutes": 30});
        let (status, _, set) = call(&shop.app, "POST", "/me/role-activations", Some(&own), Some(active)).await;
        assert_eq!(status, StatusCode::CREATED, "{set}");
        let agent = shop.agent(&shop.admin, &["auth.roles.manage", "auth.users.read"]).await;
        let lasting = json!({"memberships": [{"org_id": root, "role_ids": [manager]}]});
        let another = json!({"memberships": [{"org_id": root, "role_ids": [manager, plain], "eligible_role_ids": [manager]}]});
        for body in [&lasting, &another] {
            let (alone, decided, through) =
                shop.both_ways(&format!("/users/{eve}"), &agent, &own, "PUT", &path, Some(body.clone())).await;
            assert_eq!(alone, StatusCode::FORBIDDEN);
            assert_eq!((decided, through), (StatusCode::OK, StatusCode::FORBIDDEN), "{body}");
        }
        // Sửa role thường mình đang giữ thành có quyền tạm đó: cũng là giữ lại nó.
        let both = json!({"memberships": [{"org_id": root, "role_ids": [manager, plain], "eligible_role_ids": [manager]}]});
        let (status, _, set) =
            call(&shop.app, "PUT", &path, Some(&shop.admin), Some(both)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let wider = json!({"name": "plain", "permissions": ["auth.users.read", "auth.roles.manage"]});
        let role = format!("/roles/{plain}");
        let (alone, decided, through) =
            shop.both_ways(&role, &agent, &own, "PUT", &role, Some(wider)).await;
        assert_eq!(alone, StatusCode::FORBIDDEN);
        assert_eq!((decided, through), (StatusCode::OK, StatusCode::FORBIDDEN));
        let (_, decided, through) =
            shop.both_ways(&format!("/users/{eve}"), &agent, &shop.admin, "PUT", &path, Some(lasting)).await;
        assert_eq!((decided, through), (StatusCode::OK, StatusCode::PRECONDITION_FAILED));
    })
    .await
    .unwrap();
}
