//! Người tự đổi role / membership của chính mình (hay sửa role mình đang giữ): quyền dùng để kiểm là quyền đọc lại
//! trong transaction ghi, không phải bản nạp lúc xác thực request — bản đó có thể đã cũ (một lần đổi khác vừa commit).
//! Cả SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::RoleInput;
use crate::testing::Services;

struct Setup {
    ada: Uuid,
    manager: Uuid,
    extra: Uuid,
    /// Quyền của ada nạp khi `extra` đang được kích hoạt.
    principal: Principal,
}

/// ada giữ thường trực role `manager` (quản lý role), và chỉ đủ điều kiện cho `extra` (`auth.delegations.read`) —
/// đang kích hoạt nó. Trả quyền của ada nạp lúc này (có cả `extra`).
async fn setup(app: &TestApp, services: &Services) -> Setup {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let admin = bearer(app, "root@example.com", PASSWORD).await;
    let mut ids = Vec::new();
    for (name, permissions) in [
        ("manager", json!(["auth.roles.manage", "auth.roles.read"])),
        ("extra", json!(["auth.delegations.read"])),
    ] {
        let body = json!({"name": name, "permissions": permissions});
        let (status, _, role) = call(app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        ids.push(role["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap());
    }
    let (manager, extra) = (ids[0], ids[1]);
    let path = format!("/roles/{extra}/activation");
    let body = json!({"max_minutes": 60, "requires_approval": false});
    let (status, _, rule) = call(app, "PUT", &path, Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let ada = services.users.find_by_email(tenant, "ada@example.com").await.unwrap().unwrap().id;
    let body = json!({"memberships": [{
        "org_id": tenant.id().as_uuid(),
        "role_ids": [manager, extra],
        "eligible_role_ids": [extra],
    }]});
    let path = format!("/users/{ada}/memberships");
    let (status, _, saved) = call(app, "PUT", &path, Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let token = bearer(app, "ada@example.com", PASSWORD).await;
    let body = json!({
        "role_id": extra,
        "org_id": tenant.id().as_uuid(),
        "reason": "Check the delegations of this tenant",
        "minutes": 30,
    });
    let (status, _, active) =
        call(app, "POST", "/me/role-activations", Some(&token), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{active}");
    let principal = services.roles.user_principal(tenant, ada).await.unwrap().unwrap().1;
    assert!(principal.has(&crate::permissions::DELEGATIONS_READ));
    Setup { ada, manager, extra, principal }
}

/// ada tự gỡ role đủ điều kiện `extra` (lần kích hoạt kết thúc) bằng quyền đang có.
async fn drop_extra(services: &Services, setup: &Setup) {
    let root = services.tenant.id().as_uuid();
    services
        .roles
        .set_memberships(
            &services.tenant,
            &setup.principal,
            setup.ada,
            vec![(root, vec![setup.manager])],
        )
        .await
        .unwrap();
}

async fn roles_of(services: &Services, user_id: Uuid) -> Vec<Uuid> {
    let roles = services.roles.user_roles(&services.tenant, user_id).await.unwrap();
    roles.into_iter().map(|role| role.id).collect()
}

#[tokio::test]
async fn tu_gan_role_kiem_bang_quyen_doc_lai_trong_transaction() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let setup = setup(&app, &services).await;
        drop_extra(&services, &setup).await;
        // Quyền nạp trước lần gỡ (request song song đã xác thực xong) không còn dùng được để tự cấp lại `extra`.
        let refused = services
            .roles
            .set_user_roles_as(
                &services.tenant,
                &setup.principal,
                setup.ada,
                vec![setup.manager, setup.extra],
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.role_beyond_you", "{refused:?}");
        assert_eq!(roles_of(&services, setup.ada).await, vec![setup.manager]);
        // Đường membership cũng vậy.
        let root = services.tenant.id().as_uuid();
        let refused = services
            .roles
            .set_memberships(
                &services.tenant,
                &setup.principal,
                setup.ada,
                vec![(root, vec![setup.manager, setup.extra])],
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.role_beyond_you", "{refused:?}");
        assert_eq!(roles_of(&services, setup.ada).await, vec![setup.manager]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_role_minh_giu_kiem_bang_quyen_doc_lai_trong_transaction() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let setup = setup(&app, &services).await;
        drop_extra(&services, &setup).await;
        // Thêm permission của `extra` vào `manager` (ada giữ thường trực) bằng quyền nạp trước lần gỡ: bị chặn.
        let input = RoleInput {
            name: "manager".to_owned(),
            description: String::new(),
            permissions: ["auth.roles.manage", "auth.roles.read", "auth.delegations.read"]
                .map(str::to_owned)
                .to_vec(),
            grants: Vec::new(),
            denies: Vec::new(),
            requires_mfa: false,
        };
        let refused = services
            .roles
            .update_as(&services.tenant, &setup.principal, setup.manager, input, None)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.permission_beyond_you", "{refused:?}");
        let role = services.roles.get(&services.tenant, setup.manager).await.unwrap();
        assert!(!role.permissions.iter().any(|name| name == "auth.delegations.read"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gan_cho_nguoi_khac_van_dung_quyen_tam() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let setup = setup(&app, &services).await;
        // Quyền tạm vẫn dùng được cho người khác (đúng mục đích kích hoạt).
        let bob = services
            .users
            .create(
                &services.tenant,
                autoxide_kernel::event::Actor::system(),
                crate::user::NewUser {
                    email: "bob@example.com".to_owned(),
                    name: "Bob".to_owned(),
                    password: None,
                },
            )
            .await
            .unwrap()
            .id;
        services
            .roles
            .set_user_roles_as(&services.tenant, &setup.principal, bob, vec![setup.extra])
            .await
            .unwrap();
        assert_eq!(roles_of(&services, bob).await, vec![setup.extra]);
    })
    .await
    .unwrap();
}
