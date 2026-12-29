//! Việc chỉ người của CHÍNH khách này làm (mời người, bảo lãnh thành viên nhóm SCIM): nhân sự nền tảng vào bằng lần cấp hỗ trợ không tự làm được thì
//! cũng không duyệt cho agent làm. Và quyền người duyệt chỉ có lúc khác, nơi khác thì lần duyệt không mở ra.

use super::*;
use crate::role::RoleInput;
use crate::scim::tests::{scim, scim_token};
use crate::testing::{person, sign_in};
use autoxide_testkit::http::Method;

async fn send(
    app: &TestApp,
    path: &str,
    token: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request =
        app.request(Method::POST, path).header("authorization", &format!("Bearer {token}"));
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Agent của khách `shop` xin `path`; nhân sự nền tảng (`guest`) tự làm và duyệt đều bị từ chối, người của `shop` (`boss`) duyệt
/// thì chạy.
async fn only_home(app: &TestApp, agent: &str, guest: &str, boss: &str, path: &str, body: Value) {
    let inside = ("autoxide-tenant", "shop");
    let (alone, refused) = send(app, path, guest, &[inside], Some(body.clone())).await;
    assert_eq!(alone, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "auth.home_account_required");
    for (approver, headers, runs) in [(guest, &[inside][..], false), (boss, &[], true)] {
        let (status, asked) = send(app, path, agent, &[], Some(body.clone())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
        let id = asked["data"]["id"].as_str().unwrap();
        let approve = format!("/api/v1/kernel/approvals/{id}/approve");
        let (status, decided) = send(app, &approve, approver, headers, None).await;
        assert_eq!(status, StatusCode::OK, "{decided}");
        let approval = [("autoxide-approval", id)];
        let (status, ran) = send(app, path, agent, &approval, Some(body.clone())).await;
        assert_eq!(status.is_success(), runs, "{ran}");
        if !runs {
            assert_eq!(ran["code"], "kernel.approval_too_narrow", "{ran}");
            assert!(ran["detail"].as_str().unwrap().contains("auth.home_account_required"));
        }
    }
}

#[tokio::test]
async fn nguoi_tu_khach_khac_khong_duyet_viec_cua_nguoi_trong_khach() {
    const PERMISSIONS: [&str; 5] = [
        "auth.invitations.manage",
        "auth.roles.manage",
        "auth.scim.manage",
        "auth.read_personal",
        "auth.users.read",
    ];
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: std::sync::Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("shop")
            .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (platform, shop) = (app.default_tenant(), app.tenant("shop").await.unwrap());
        for (tenant, email) in [(&platform, "boss@platform.example"), (&shop, "boss@shop.example")]
        {
            let id = person(&services, tenant, email).await;
            let write = tenant.db().begin_write().await.unwrap();
            crate::role::grant_admin(&write, tenant, id).await.unwrap();
            write.commit().await.unwrap();
            crate::testing::admin_without_mfa(tenant).await;
        }
        let guest_id = person(&services, &platform, "guest@platform.example").await;
        let role = RoleInput {
            denies: vec![],
            requires_mfa: false,
            name: "visit".into(),
            description: String::new(),
            permissions: PERMISSIONS.map(str::to_owned).to_vec(),
            grants: vec![],
        };
        let role = services.roles.create(&platform, Actor::system(), role).await.unwrap();
        services.roles.set_user_roles(&platform, Actor::system(), guest_id, vec![role.id]).await.unwrap();
        let platform_boss = sign_in(&app, "default", "boss@platform.example").await;
        let boss = sign_in(&app, "shop", "boss@shop.example").await;
        let guest = sign_in(&app, "default", "guest@platform.example").await;
        let root = shop.id().as_uuid();
        let post = async |path: &str, token: &str, body: Value| {
            let answer = send(&app, path, token, &[], Some(body)).await;
            assert_eq!(answer.0, StatusCode::CREATED, "{path}: {}", answer.1);
            answer.1["data"].clone()
        };
        let mode = app.put("/api/v1/auth/support-access/mode").token(&boss);
        let mode = mode.json(json!({"mode": "standing"})).send().await.unwrap();
        assert_eq!(mode.status_code(), StatusCode::OK, "{}", mode.text());
        let entry = json!({"tenant_id": root, "staff_user_id": guest_id, "role_id": role.id, "basis": "support", "reason": "Help the shop with its accounts", "hours": 2});
        post("/api/v1/auth/support-grants", &platform_boss, entry).await;
        let key = json!({"name": "robot", "kind": "agent", "permissions": PERMISSIONS, "current_password": PASSWORD});
        let agent = post("/api/v1/auth/api-keys", &boss, key).await["key"].clone();
        let agent = agent.as_str().unwrap();
        let seer = json!({"name": "seer", "permissions": ["auth.users.read"]});
        let seer = post("/api/v1/auth/roles", &boss, seer).await["id"].clone();

        let invite = json!({"email": "new@shop.example", "org_id": root, "role_ids": [seer]});
        only_home(&app, agent, &guest, &boss, "/api/v1/auth/invitations", invite).await;

        let token = scim_token(&app, &format!("Bearer {boss}"), None).await;
        let group = json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "Ops"});
        let (status, group) = scim(&app, "POST", "/Groups", &token, Some(group)).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        let user = json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": "w@shop.example", "active": true, "emails": [{"value": "w@shop.example", "primary": true}]});
        let (status, user) = scim(&app, "POST", "/Users", &token, Some(user)).await;
        assert_eq!(status, StatusCode::CREATED, "{user}");
        let (group, user) = (group["id"].as_str().unwrap(), user["id"].as_str().unwrap());
        let add = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": [{"op": "add", "path": "members", "value": [{"value": user}]}]});
        let (status, body) =
            scim(&app, "PATCH", &format!("/Groups/{group}"), &token, Some(add)).await;
        assert!(status.is_success(), "{body}");
        let path = format!("/api/v1/auth/scim/groups/{group}/members/{user}/approve");
        only_home(&app, agent, &guest, &boss, &path, json!({"email": "w@shop.example"})).await;
    })
    .await
    .unwrap();
}

/// Người duyệt có quyền thường trực để duyệt, còn quyền mạnh của role đem trao thì chỉ có từ địa chỉ khác: tự trao không được,
/// duyệt cho agent trao cũng không.
#[tokio::test]
async fn quyen_co_dieu_kien_khong_mo_qua_lan_duyet() {
    const MANAGE: [&str; 2] = ["auth.roles.manage", "auth.users.read"];
    const STRONG: [&str; 2] = ["auth.support_access.manage", "auth.scim.manage"];
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let hr = shop.role("hr", &MANAGE, json!([])).await;
        let strong = shop.role("strong", &STRONG, json!([])).await;
        let carol = shop.person("carol", shop.root, &hr).await;
        let target = shop.person("target", shop.root, &hr).await;
        let agent = shop.agent(&shop.admin, &[MANAGE, STRONG].concat()).await;
        // 203.0.113.0/24: dải địa chỉ dành cho tài liệu, test không bao giờ gọi từ đó.
        for (place, expected) in [
            (json!({"allowed_ips": ["203.0.113.7"]}), StatusCode::FORBIDDEN),
            (Value::Null, StatusCode::OK),
        ] {
            let body = json!({"memberships": [
                {"org_id": shop.root.as_uuid(), "role_ids": [hr]},
                {"org_id": shop.a.as_uuid(), "role_ids": [strong], "conditions": place},
            ]});
            let path = format!("/users/{carol}/memberships");
            let (status, _, set) =
                call(&shop.app, "PUT", &path, Some(&shop.admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{set}");
            let own = shop.sign_in("carol").await;
            let about = format!("/users/{target}");
            let give = json!({"memberships": [
                {"org_id": shop.root.as_uuid(), "role_ids": [hr]},
                {"org_id": shop.a.as_uuid(), "role_ids": [strong]},
            ]});
            let path = format!("{about}/memberships");
            // Lần được phép: chỉ hỏi qua agent (tự làm trước thì ETag đổi).
            if expected == StatusCode::OK {
                let answer = shop.both_ways(&about, &agent, &own, "PUT", &path, Some(give)).await;
                assert_eq!((answer.0, answer.1), (StatusCode::OK, StatusCode::OK));
                assert_eq!(answer.2, StatusCode::PRECONDITION_FAILED);
            } else {
                let answer = shop.both_ways(&about, &agent, &own, "PUT", &path, Some(give)).await;
                assert_eq!(answer, (expected, StatusCode::OK, expected));
            }
        }
    })
    .await
    .unwrap();
}
