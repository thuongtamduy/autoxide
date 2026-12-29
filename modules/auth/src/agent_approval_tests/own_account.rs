//! Việc người duyệt không được làm cho CHÍNH MÌNH thì cũng không duyệt cho agent làm: giữ lại quyền tạm, thoát điều kiện của
//! membership, bỏ người thứ hai, tự cho mình vào khách; và việc chỉ người của chính khách mới làm.

use super::*;
use autoxide_testkit::http::Method;

const MANAGE: [&str; 2] = ["auth.roles.manage", "auth.users.read"];
/// Người duyệt tự làm thì bị từ chối; họ duyệt được yêu cầu nhưng lệnh không chạy.
const REFUSED: (StatusCode, StatusCode, StatusCode) =
    (StatusCode::FORBIDDEN, StatusCode::OK, StatusCode::FORBIDDEN);

impl Shop {
    /// Role `role` thành role kích hoạt được, `name` đủ điều kiện giữ nó ở gốc và đang kích hoạt: (id, bearer).
    async fn temporary(&self, name: &str, role: &str) -> (uuid::Uuid, String) {
        let plain = self.role(&format!("{name}-plain"), &["auth.users.read"], json!([])).await;
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let path = format!("/roles/{role}/activation");
        let (status, _, set) = call(&self.app, "PUT", &path, Some(&self.admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let id = self.person(name, self.root, &plain).await;
        let root = self.root.as_uuid();
        self.members(
            id,
            json!([{"org_id": root, "role_ids": [role], "eligible_role_ids": [role]}]),
        )
        .await;
        let own = self.sign_in(name).await;
        let active =
            json!({"role_id": role, "org_id": root, "reason": "Fix a broken role", "minutes": 30});
        let (status, _, set) =
            call(&self.app, "POST", "/me/role-activations", Some(&own), Some(active)).await;
        assert_eq!(status, StatusCode::CREATED, "{set}");
        (id, own)
    }

    async fn members(&self, id: uuid::Uuid, memberships: Value) {
        let path = format!("/users/{id}/memberships");
        let body = json!({"memberships": memberships});
        let (status, _, set) = call(&self.app, "PUT", &path, Some(&self.admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
    }
}

/// Quyền TẠM (role đủ điều kiện vừa kích hoạt) không thành quyền thường trực, và luật kích hoạt của role đó không nới; quản trị
/// viên khác duyệt thì được.
#[tokio::test]
async fn khong_giu_lai_quyen_tam() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let manager = shop.role("manager", &MANAGE, json!([])).await;
        let (eve, own) = shop.temporary("eve", &manager).await;
        let plain = shop.role("plain", &["auth.users.read"], json!([])).await;
        let root = shop.root.as_uuid();
        let agent = shop.agent(&shop.admin, &MANAGE).await;
        let me = format!("/users/{eve}");
        let path = format!("{me}/memberships");
        let lasting = json!({"memberships": [{"org_id": root, "role_ids": [manager]}]});
        let another = json!({"memberships": [{"org_id": root, "role_ids": [manager, plain], "eligible_role_ids": [manager]}]});
        // Role khác mang đúng quyền tạm đó, giữ thường trực.
        let twin = shop.role("twin", &MANAGE, json!([])).await;
        let twin = json!({"memberships": [{"org_id": root, "role_ids": [manager, twin], "eligible_role_ids": [manager]}]});
        for body in [&lasting, &another, &twin] {
            let answer = shop.both_ways(&me, &agent, &own, "PUT", &path, Some(body.clone())).await;
            assert_eq!(answer, REFUSED, "{body}");
        }
        // Bỏ người thứ hai, hay kéo dài lần kích hoạt, của role mình chỉ đủ điều kiện.
        let rule = format!("/roles/{manager}/activation");
        let wider = json!({"max_minutes": 1440, "requires_approval": false});
        let answer = shop.both_ways(&rule, &agent, &own, "PUT", &rule, Some(wider.clone())).await;
        assert_eq!(answer, REFUSED);
        // Sửa role thường mình đang giữ thành có quyền tạm đó: cũng là giữ lại nó.
        shop.members(eve, another["memberships"].clone()).await;
        let role = format!("/roles/{plain}");
        let body = json!({"name": "plain", "permissions": MANAGE});
        assert_eq!(shop.both_ways(&role, &agent, &own, "PUT", &role, Some(body)).await, REFUSED);
        // Quản trị viên duyệt thì chạy (412: họ vừa tự làm xong, ETag đã đổi).
        let allowed = (StatusCode::OK, StatusCode::OK, StatusCode::PRECONDITION_FAILED);
        assert_eq!(shop.both_ways(&me, &agent, &shop.admin, "PUT", &path, Some(lasting)).await, allowed);
        let (alone, decided, through) =
            shop.both_ways(&rule, &agent, &shop.admin, "PUT", &rule, Some(wider)).await;
        assert_eq!((alone, decided), (StatusCode::OK, StatusCode::OK));
        assert_ne!(through, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Membership có điều kiện (giờ, dải IP): không tự bỏ điều kiện, tự thêm role, hay sửa role mình giữ.
#[tokio::test]
async fn khong_thoat_dieu_kien_cua_minh() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let root = shop.root.as_uuid();
        let hr = shop.role("hr", &MANAGE, json!([])).await;
        let plain = shop.role("plain", &["auth.users.read"], json!([])).await;
        let carol = shop.person("carol", shop.root, &hr).await;
        let always = json!({"hours": {"days": [1,2,3,4,5,6,7], "from": "00:00", "to": "24:00", "time_zone": "UTC"}});
        shop.members(carol, json!([{"org_id": root, "role_ids": [hr], "conditions": always}])).await;
        let own = shop.sign_in("carol").await;
        let agent = shop.agent(&shop.admin, &MANAGE).await;
        let (me, role) = (format!("/users/{carol}"), format!("/roles/{hr}"));
        let free = json!({"memberships": [{"org_id": root, "role_ids": [hr], "conditions": null}]});
        for (about, path, body) in [
            (&me, format!("{me}/memberships"), free),
            (&me, format!("{me}/roles"), json!({"role_ids": [hr, plain]})),
            (&role, role.clone(), json!({"name": "hr", "permissions": MANAGE, "description": "x"})),
        ] {
            let answer = shop.both_ways(about, &agent, &own, "PUT", &path, Some(body)).await;
            assert_eq!(answer, REFUSED, "{path}");
        }
    })
    .await
    .unwrap();
}

/// Ánh xạ nhóm SCIM cấp role mãi: người chỉ giữ quyền tạm không đặt được, tự làm hay duyệt cho agent.
#[tokio::test]
async fn quyen_tam_khong_dat_anh_xa_scim() {
    use crate::scim::tests::{scim, scim_token};
    const ALL: [&str; 3] = ["auth.roles.manage", "auth.users.read", "auth.scim.manage"];
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let root = shop.root.as_uuid();
        let temp = shop.role("temp", &ALL, json!([])).await;
        let (_, own) = shop.temporary("eve", &temp).await;
        let agent = shop.agent(&shop.admin, &ALL).await;
        let token = scim_token(&shop.app, &shop.admin, None).await;
        let group = json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "Ops"});
        let (status, group) = scim(&shop.app, "POST", "/Groups", &token, Some(group)).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        let rule = json!({"group_id": group["id"], "org_id": root, "role_id": temp});
        let path = "/scim/group-mappings";
        let answer = shop.both_ways("", &agent, &own, "POST", path, Some(rule.clone())).await;
        // 422: role trong thân không trao được bằng quyền tạm; người duyệt bị từ chối thì agent được bảo xin người khác.
        let refused = StatusCode::UNPROCESSABLE_ENTITY;
        assert_eq!(answer, (refused, StatusCode::OK, StatusCode::FORBIDDEN));
        let (alone, decided, through) =
            shop.both_ways("", &agent, &shop.admin, "POST", path, Some(rule)).await;
        assert_eq!((alone, decided), (StatusCode::CREATED, StatusCode::OK));
        assert_ne!(through, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Hai người: người được vào khách không phải người duyệt lần cấp đó.
#[tokio::test]
async fn khong_duyet_cho_minh_vao_khach() {
    use crate::support_tests::{call as at, setup};
    TestDatabase::run(async |test| {
        let (s, services) = setup(test).await;
        let platform = services.tenant.clone();
        let bob = crate::testing::person(&services, &platform, "bob@platform.example").await;
        let write = platform.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &platform, bob).await.unwrap();
        write.commit().await.unwrap();
        let bob_in = crate::testing::sign_in(&s.app, "default", "bob@platform.example").await;
        let key = json!({"name": "robot", "kind": "agent", "permissions": ["auth.support.grant", "auth.end_users.read"], "current_password": PASSWORD});
        let (st, k) = at(&s, "POST", "/api-keys", &s.platform_admin, None, Some(key)).await;
        assert_eq!(st, StatusCode::CREATED, "{k}");
        let agent = k["data"]["key"].as_str().unwrap().to_owned();
        for (own, staff) in [(true, bob), (false, s.agent_id)] {
            let grant = json!({"tenant_id": s.shop.id().as_uuid(), "staff_user_id": staff, "role_id": s.role_id, "basis": "support", "reason": "Customer asked for help with their accounts", "hours": 2});
            let (st, asked) = at(&s, "POST", "/support-grants", &agent, None, Some(grant.clone())).await;
            assert_eq!(st, StatusCode::ACCEPTED, "{asked}");
            let id = asked["data"]["id"].as_str().unwrap().to_owned();
            let ok = s.app.post(&format!("/api/v1/kernel/approvals/{id}/approve")).token(&bob_in).send().await.unwrap();
            let ran = s.app.post("/api/v1/auth/support-grants").token(&agent).header("autoxide-approval", &id).json(grant).send().await.unwrap();
            assert_eq!(ok.status_code(), StatusCode::OK, "{}", ok.text());
            if own {
                assert_eq!(ran.json()["code"], "kernel.approval_too_narrow", "{}", ran.text());
            } else {
                assert_eq!(ran.status_code(), StatusCode::CREATED, "{}", ran.text());
            }
        }
    }).await.unwrap();
}

/// Lời mời của agent do người chỉ có quyền tạm duyệt, gửi tới chính họ: nhận nó là tự gán role, nên không nhận được; lời mời tới
/// người khác thì nhận được như thường.
#[tokio::test]
async fn khong_duyet_loi_moi_cho_chinh_minh() {
    const INVITE: [&str; 2] = ["auth.invitations.manage", "auth.users.read"];
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let temp = shop.role("temp", &INVITE, json!([])).await;
        let plain = shop.role("other", &["auth.users.read"], json!([])).await;
        let (eve, own) = shop.temporary("eve", &temp).await;
        let mate = shop.person("mate", shop.root, &plain).await;
        let mate_in = shop.sign_in("mate").await;
        let agent = shop.agent(&shop.admin, &INVITE).await;
        for (email, id, session, taken) in
            [("eve@example.com", eve, &own, false), ("mate@example.com", mate, &mate_in, true)]
        {
            let invite = json!({"email": email, "org_id": shop.root.as_uuid(), "role_ids": [temp]});
            let path = "/invitations";
            let headers = [("authorization", agent.as_str())];
            let (_, _, asked) =
                call_with(&shop.app, "POST", path, &headers, Some(invite.clone())).await;
            let approval = asked["data"]["id"].as_str().unwrap();
            let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
            let approved =
                shop.app.post(&approve).header("authorization", &own).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            let headers = [("authorization", agent.as_str()), ("autoxide-approval", approval)];
            let (status, _, made) =
                call_with(&shop.app, "POST", path, &headers, Some(invite)).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            assert_eq!(made["data"]["invited_by"], json!(eve), "{made}");
            let worker =
                shop.app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
            while worker.run_once().await.unwrap() > 0 {}
            let token = json!({"token": crate::testing::last_token(&shop.services)});
            let (status, _, answer) =
                call(&shop.app, "POST", "/invitations/accept", Some(session), Some(token)).await;
            assert_eq!(status.is_success(), taken, "{email}: {answer}");
            let tenant = &shop.services.tenant;
            let lasting = shop.services.roles.lasting_principal(tenant, id).await.unwrap().unwrap();
            assert_eq!(lasting.allows("auth.invitations.manage"), taken, "{email}");
        }
    })
    .await
    .unwrap();
}
