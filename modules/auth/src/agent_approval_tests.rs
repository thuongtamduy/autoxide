//! Lệnh của agent đã duyệt không làm được việc mà chính người duyệt không tự làm được: `auth` xét mọi quyền của người gọi (trao
//! quyền, đụng tài khoản người khác), và các luật "không tự làm cho mình" tính cả người duyệt. Cả SQLite và Postgres.

mod home_account;
mod lost_rights_tests;
mod own_account;
mod who_lacks;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::{PASSWORD, app_built, bearer, call, call_with};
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
    shop_built(test, |builder| builder).await
}

/// Như [`shop`], app thêm phần của `extra`.
async fn shop_built(
    test: &TestDatabase,
    extra: impl FnOnce(TestAppBuilder<'_>) -> TestAppBuilder<'_>,
) -> Shop {
    let (app, services) = app_built(test, false, extra).await;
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

    /// `about`: bản ghi lấy ETag, rỗng khi không có. Người `approver` tự làm `method path` → `alone`; duyệt cho agent rồi agent gửi lại → `through`.
    async fn both_ways(
        &self,
        about: &str,
        agent: &str,
        approver: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, StatusCode, StatusCode) {
        let tag = match about {
            "" => "*".to_owned(),
            about => {
                let (_, headers, _) = call(&self.app, "GET", about, Some(&self.admin), None).await;
                headers["etag"].to_owned()
            }
        };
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
        let (through, _, answer) = call_with(&self.app, method, path, &headers, body).await;
        // Người duyệt hẹp hơn agent: nói rõ là họ thiếu, không bảo agent thiếu.
        if through == StatusCode::FORBIDDEN {
            assert_eq!(answer["code"], "kernel.approval_too_narrow", "{answer}");
        }
        (alone, decided.status_code(), through)
    }
}

const LEAD: &str = "auth.users.manage";

/// Trưởng nhánh B không xoá được người của nhánh A: duyệt cho agent của trưởng nhánh A xoá cũng không.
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
        assert_eq!((decided, through), (StatusCode::OK, StatusCode::FORBIDDEN));
        // Chính chủ agent, xoá được người đó, duyệt thì lệnh chạy (404: họ vừa tự xoá xong).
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
            .role("strong", &["auth.support_access.manage", "auth.oidc.manage"], json!([]))
            .await;
        let hr_id = shop.person("hr", shop.root, &hr).await;
        let agent = shop
            .agent(
                &shop.admin,
                &["auth.roles.manage", "auth.support_access.manage", "auth.oidc.manage"],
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
        assert_eq!((decided, through), (StatusCode::OK, StatusCode::FORBIDDEN));
    })
    .await
    .unwrap();
}

/// Phạm vi của role được trao so với quyền người duyệt như khi họ tự mời; agent có thêm quyền không liên quan thì không cản ai.
#[tokio::test]
async fn moi_nguoi_theo_quyen_cua_nguoi_duyet() {
    const INVITE: &str = "auth.invitations.manage";
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let at = |scope: &str| json!([{"permission": INVITE, "scope": scope}]);
        let whole = shop.role("whole", &[], at("tenant")).await;
        let tree = shop.role("tree", &["auth.service_accounts.manage"], at("subtree")).await;
        shop.person("chief", shop.root, &tree).await;
        shop.person("lead-a", shop.a, &tree).await;
        shop.person("lead-b", shop.b, &tree).await;
        let invite = |who: &str, org: OrgId, role: &str| {
            json!({"email": format!("{who}@new.example"), "org_id": org.as_uuid(), "role_ids": [role]})
        };
        let agent = shop.agent(&shop.admin, &[INVITE, "auth.service_accounts.manage", "auth.oidc.manage"]).await;
        let chief = shop.sign_in("chief").await;
        let refused = (StatusCode::FORBIDDEN, StatusCode::OK, StatusCode::FORBIDDEN);
        let body = invite("x1", shop.root, &whole);
        assert_eq!(shop.both_ways("", &agent, &chief, "POST", "/invitations", Some(body)).await, refused);
        // Tạo tài khoản dịch vụ không trao quyền gì: thiếu `auth.oidc.manage` của agent không cản người duyệt.
        let account = json!({"name": "svc"});
        let (alone, decided, through) =
            shop.both_ways("", &agent, &chief, "POST", "/service-accounts", Some(account)).await;
        assert_eq!((alone, decided, through), (StatusCode::CREATED, StatusCode::OK, StatusCode::CREATED));
        // Agent ở nhánh A: trưởng nhánh B không duyệt được, trưởng nhánh A thì được (409: họ vừa tự mời xong).
        let lead = shop.sign_in("lead-a").await;
        let branch = shop.agent(&lead, &[INVITE, "auth.service_accounts.manage"]).await;
        let body = invite("x2", shop.a, &tree);
        let (_, decided, through) = shop
            .both_ways("", &branch, &shop.sign_in("lead-b").await, "POST", "/invitations", Some(body.clone()))
            .await;
        assert_eq!((decided, through), (StatusCode::FORBIDDEN, StatusCode::CONFLICT));
        let body = invite("x3", shop.a, &tree);
        let (alone, decided, through) =
            shop.both_ways("", &branch, &lead, "POST", "/invitations", Some(body)).await;
        assert_eq!((alone, decided), (StatusCode::CREATED, StatusCode::OK));
        assert_ne!(through, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}
