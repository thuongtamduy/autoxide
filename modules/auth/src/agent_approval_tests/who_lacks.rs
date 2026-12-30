//! Lệnh đã duyệt bị từ chối vì quyền thì nói đúng ai thiếu: riêng agent làm được, người duyệt thì không → xin người khác duyệt;
//! chính agent không làm được → câu của luật đó, như với mọi người gọi, dù người duyệt cũng thiếu.

use super::*;

const NARROW: &str = "kernel.approval_too_narrow";

impl Shop {
    /// Agent xin `method path`, `approver` duyệt, agent gửi lại: mã lỗi của lần chạy (rỗng khi chạy được). `about` như ở
    /// [`Shop::both_ways`].
    async fn refusal(
        &self,
        about: &str,
        who: (&str, &str),
        command: (&str, &str),
        body: Option<Value>,
    ) -> String {
        let (status, ran) = self.answer(about, who, command, body).await;
        if status.is_success() {
            return String::new();
        }
        ran["code"].as_str().unwrap().to_owned()
    }

    /// Câu trả lời đầy đủ của lần chạy ở [`Self::refusal`].
    async fn answer(
        &self,
        about: &str,
        (agent, approver): (&str, &str),
        (method, path): (&str, &str),
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (_, headers, _) = call(&self.app, "GET", about, Some(&self.admin), None).await;
        let tag = headers["etag"].to_owned();
        // Chưa có bản ghi (lần đặt đầu): lệnh nêu đúng điều đó.
        let version = if tag.is_empty() { ("if-none-match", "*") } else { ("if-match", &*tag) };
        let mut headers = vec![("authorization", agent), version];
        let (status, _, asked) = call_with(&self.app, method, path, &headers, body.clone()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
        let id = asked["data"]["id"].as_str().unwrap().to_owned();
        let approve = format!("/api/v1/kernel/approvals/{id}/approve");
        let decided =
            self.app.post(&approve).header("authorization", approver).send().await.unwrap();
        assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
        headers.push(("autoxide-approval", id.as_str()));
        let (status, _, ran) = call_with(&self.app, method, path, &headers, body).await;
        (status, ran)
    }
}

/// Mọi luật "chỉ làm được thứ mình có" của `auth`: trao role, sửa role, đụng tài khoản người khác.
#[tokio::test]
async fn noi_dung_ai_thieu_khi_trao_quyen() {
    const MANAGE: [&str; 4] =
        ["auth.roles.manage", "auth.users.manage", "auth.users.read", "auth.invitations.manage"];
    const STRONG: &str = "auth.support_access.manage";
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let root = shop.root.as_uuid();
        let hr = shop.role("hr", &MANAGE, json!([])).await;
        shop.person("hr", shop.root, &hr).await;
        let hr_in = shop.sign_in("hr").await;
        let strong = shop.role("strong", &[STRONG], json!([])).await;
        let secure = json!({"name": "secure", "permissions": [STRONG], "requires_mfa": true});
        let (status, _, secure) =
            call(&shop.app, "POST", "/roles", Some(&shop.admin), Some(secure)).await;
        assert_eq!(status, StatusCode::CREATED, "{secure}");
        let secure = format!("/roles/{}", secure["data"]["id"].as_str().unwrap());
        let plain = shop.role("plain", &["auth.users.read"], json!([])).await;
        let mate = shop.person("mate", shop.root, &plain).await;
        let chief = shop.person("chief", shop.root, &strong).await;
        let permissions = |more: &[&'static str]| [&MANAGE[..], more].concat();
        let able = shop.agent(&shop.admin, &permissions(&[STRONG])).await;
        // Thiếu đúng thứ lệnh cần, và có một quyền khác mà người duyệt không có: người duyệt thiếu quyền đó không phải là lý do.
        let unable = shop.agent(&shop.admin, &permissions(&["auth.oidc.manage"])).await;
        let (mate, chief) = (format!("/users/{mate}"), format!("/users/{chief}"));
        let (role, rule) = (format!("/roles/{plain}"), format!("/roles/{strong}/activation"));
        let give = json!({"role_ids": [plain, strong]});
        let members = json!({"memberships": [{"org_id": root, "role_ids": [plain, strong]}]});
        let wider = json!({"name": "plain", "permissions": ["auth.users.read", STRONG]});
        let looser = json!({"name": "secure", "permissions": [STRONG], "requires_mfa": false});
        let timed = json!({"max_minutes": 60, "requires_approval": true});
        let invite = json!({"email": "x@new.example", "org_id": root, "role_ids": [strong]});
        let role_code = "auth.role_beyond_you";
        for (about, method, path, body, own) in [
            (&mate, "PUT", format!("{mate}/roles"), Some(give), role_code),
            (&mate, "PUT", format!("{mate}/memberships"), Some(members), role_code),
            (&mate, "POST", "/invitations".to_owned(), Some(invite), role_code),
            (&role, "PUT", role.clone(), Some(wider), "auth.permission_beyond_you"),
            (&secure, "PUT", secure.clone(), Some(looser), role_code),
            (&rule, "PUT", rule.clone(), Some(timed), role_code),
            (&chief, "DELETE", chief.clone(), None, "auth.target_has_more_permissions"),
        ] {
            let command = (method, path.as_str());
            let code = shop.refusal(about, (&able, &hr_in), command, body.clone()).await;
            assert_eq!(code, NARROW, "{method} {path}: chỉ người duyệt thiếu");
            let code = shop.refusal(about, (&unable, &hr_in), command, body.clone()).await;
            assert_eq!(code, own, "{method} {path}: cả hai cùng thiếu");
            let code = shop.refusal(about, (&unable, &shop.admin), command, body.clone()).await;
            assert_eq!(code, own, "{method} {path}: chỉ agent thiếu");
            let code = shop.refusal(about, (&able, &shop.admin), command, body).await;
            assert_eq!(code, "", "{method} {path}: cả hai cùng đủ");
        }
    })
    .await
    .unwrap();
}

/// Agent và người duyệt thiếu quyền ở hai role khác nhau: lỗi chỉ nêu role mà chính agent thiếu.
#[tokio::test]
async fn chi_neu_role_agent_thieu() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let manage = ["auth.roles.manage", "auth.users.read"];
        let hr = shop.role("hr", &manage, json!([])).await;
        shop.person("hr", shop.root, &hr).await;
        let approver = shop.sign_in("hr").await;
        let plain = shop.role("plain", &["auth.users.read"], json!([])).await;
        let mate = shop.person("mate", shop.root, &plain).await;
        let theirs = shop.role("theirs", &["auth.support_access.manage"], json!([])).await;
        let ours = shop.role("ours", &["auth.oidc.manage"], json!([])).await;
        let agent =
            shop.agent(&shop.admin, &[&manage[..], &["auth.support_access.manage"]].concat()).await;
        let path = format!("/users/{mate}/memberships");
        let root = shop.root.as_uuid();
        let body = json!({"memberships": [{"org_id": root, "role_ids": [theirs, ours]}]});
        let about = format!("/users/{mate}");
        let who = (&*agent, &*approver);
        let (_, refused) = shop.answer(&about, who, ("PUT", &path), Some(body)).await;
        assert_eq!(refused["code"], "auth.role_beyond_you", "{refused}");
        let named = refused["errors"].as_array().unwrap();
        assert_eq!(named.len(), 1, "{refused}");
        assert!(named[0]["detail"].as_str().unwrap().contains("`ours`"), "{refused}");
    })
    .await
    .unwrap();
}

/// Đơn vị được gán ngoài phạm vi của ai thì nói người đó.
#[tokio::test]
async fn noi_dung_ai_khong_toi_don_vi() {
    const INVITE: &str = "auth.invitations.manage";
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let root = shop.root.as_uuid();
        let hr = shop.role("hr", &["auth.roles.manage", "auth.users.read"], json!([])).await;
        let tree = json!([{"permission": INVITE, "scope": "subtree"}]);
        let lead = shop.role("lead", &[], tree).await;
        let none = shop.role("none", &[], json!([])).await;
        // Quản lý role ở gốc, nhưng chỉ mời được người vào nhánh A.
        let lead_a = shop.person("lead-a", shop.root, &hr).await;
        let own = json!([{"org_id": root, "role_ids": [hr]}, {"org_id": shop.a.as_uuid(), "role_ids": [lead]}]);
        shop.members(lead_a, own).await;
        let mate = shop.person("mate", shop.a, &none).await;
        let own = shop.sign_in("lead-a").await;
        let permissions = ["auth.roles.manage", "auth.users.read", INVITE];
        let narrow = shop.agent(&own, &permissions).await;
        let wide = shop.agent(&shop.admin, &permissions).await;
        let about = format!("/users/{mate}");
        let path = format!("{about}/memberships");
        let body = json!({"memberships": [
            {"org_id": shop.a.as_uuid(), "role_ids": [none]},
            {"org_id": shop.b.as_uuid(), "role_ids": [lead]},
        ]});
        for (agent, approver, expected) in [
            (&narrow, &own, "auth.role_beyond_you"),
            (&narrow, &shop.admin, "auth.role_beyond_you"),
            (&wide, &own, NARROW),
            (&wide, &shop.admin, ""),
        ] {
            let command = ("PUT", path.as_str());
            let code = shop.refusal(&about, (agent, approver), command, Some(body.clone())).await;
            assert_eq!(code, expected);
        }
    })
    .await
    .unwrap();
}

/// Cấp quyền vào hỗ trợ bằng role mà chỉ người duyệt thiếu: là vì lần duyệt, không phải đầu vào sai.
#[tokio::test]
async fn cap_ho_tro_noi_dung_ai_thieu() {
    use crate::role::RoleInput;
    use crate::support_tests::{call as at, setup};
    TestDatabase::run(async |test| {
        let (s, services) = setup(test).await;
        let platform = services.tenant.clone();
        let bob =
            crate::testing::person(&services, &platform, "bob@platform.example").await;
        let role = RoleInput {
            denies: vec![],
            requires_mfa: false,
            name: "granter".into(),
            description: String::new(),
            permissions: vec!["auth.support.grant".into()],
            grants: vec![],
        };
        let role = services.roles.create(&platform, Actor::system(), role).await.unwrap();
        services
            .roles
            .set_user_roles(&platform, Actor::system(), bob, vec![role.id])
            .await
            .unwrap();
        let bob =
            crate::testing::sign_in(&s.app, "default", "bob@platform.example").await;
        let boss = &s.platform_admin;
        let grant = json!({"tenant_id": s.shop.id().as_uuid(), "staff_user_id": s.agent_id, "role_id": s.role_id, "basis": "support", "reason": "Customer asked for help with their accounts", "hours": 2});
        for (more, approver, status, code) in [
            ("auth.end_users.read", &bob, 403, NARROW),
            ("auth.end_users.read", boss, 201, ""),
            ("auth.oidc.manage", &bob, 422, "validation_failed"),
            ("auth.oidc.manage", boss, 422, "validation_failed"),
        ] {
            let key = json!({"name": "robot", "kind": "agent", "permissions": ["auth.support.grant", more], "current_password": PASSWORD});
            let (st, k) = at(&s, "POST", "/api-keys", boss, None, Some(key)).await;
            assert_eq!(st, StatusCode::CREATED, "{k}");
            let agent = k["data"]["key"].as_str().unwrap().to_owned();
            let (st, asked) =
                at(&s, "POST", "/support-grants", &agent, None, Some(grant.clone())).await;
            assert_eq!(st, StatusCode::ACCEPTED, "{asked}");
            let id = asked["data"]["id"].as_str().unwrap().to_owned();
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let ok = s.app.post(&approve).token(approver).send().await.unwrap();
            assert_eq!(ok.status_code(), StatusCode::OK, "{}", ok.text());
            let ran = s
                .app
                .post("/api/v1/auth/support-grants")
                .token(&agent)
                .header("autoxide-approval", &id)
                .json(grant.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(ran.status_code().as_u16(), status, "{more}: {}", ran.text());
            assert_eq!(ran.json()["code"].as_str().unwrap_or_default(), code, "{}", ran.text());
        }
    })
    .await
    .unwrap();
}
