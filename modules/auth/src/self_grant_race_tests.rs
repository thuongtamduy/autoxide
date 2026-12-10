//! Tự nhận role (nhận lời mời chính mình gửi) chạy đồng thời với lần sửa role đó bởi CHÍNH người nhận, bằng quyền nạp
//! lúc xác thực request mà quyền lâu dài không có (như quyền vừa bị gỡ giữa lúc xác thực và lúc ghi). Chạy lần lượt theo
//! thứ tự nào cũng có một lệnh bị từ chối — nhận trước thì lần sửa đòi quyền lâu dài (người sửa đang giữ role), sửa trước
//! thì role vượt quyền lâu dài nên không nhận được. Chạy đồng thời cũng không được để lại "giữ role VÀ role có permission
//! ngoài quyền lâu dài": hai bên nối đuôi nhau nhờ khoá role toàn quyền lấy trước khi đọc role. Cả SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::RoleInput;
use crate::testing::Services;

/// Số vòng đua: mỗi vòng một role và một lời mời mới.
const ROUNDS: usize = 32;

/// Quản trị viên `root`; ada giữ thường trực `manager` (quản lý role, mời người; không có `auth.delegations.read`).
/// Trả header `Authorization` của root và của ada.
async fn setup(app: &TestApp, services: &Services) -> (String, String) {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let admin = bearer(app, "root@example.com", PASSWORD).await;
    let permissions = json!(["auth.roles.manage", "auth.roles.read", "auth.invitations.manage"]);
    let body = json!({"name": "manager", "permissions": permissions});
    let (status, _, role) = call(app, "POST", "/roles", Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    let manager = role["data"]["id"].as_str().unwrap().to_owned();
    let ada = services.users.find_by_email(tenant, "ada@example.com").await.unwrap().unwrap().id;
    let path = format!("/users/{ada}/roles");
    let (status, _, saved) =
        call(app, "PUT", &path, Some(&admin), Some(json!({"role_ids": [manager]}))).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    (admin, bearer(app, "ada@example.com", PASSWORD).await)
}

/// Role mới `name` chỉ có `auth.roles.read` (ada có thường trực); trả ID.
async fn target_role(app: &TestApp, admin: &str, name: &str) -> Uuid {
    let body = json!({"name": name, "permissions": ["auth.roles.read"]});
    let (status, _, role) = call(app, "POST", "/roles", Some(admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    role["data"]["id"].as_str().unwrap().parse().unwrap()
}

/// ada tự mời mình nhận role `role`: trả token trong mail mời.
async fn invite_self(app: &TestApp, services: &Services, ada: &str, role: Uuid) -> String {
    let body = json!({"email": "ada@example.com", "role_ids": [role]});
    let (status, _, invited) = call(app, "POST", "/invitations", Some(ada), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{invited}");
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
    crate::testing::last_token(services)
}

/// Role `role` có `auth.delegations.read` không, và ada có giữ nó không.
async fn outcome(services: &Services, ada: Uuid, role: Uuid) -> (bool, bool) {
    let tenant = &services.tenant;
    let found = services.roles.get(tenant, role).await.unwrap();
    let widened = found.permissions.iter().any(|name| name == "auth.delegations.read");
    let held = services.roles.user_roles(tenant, ada).await.unwrap();
    (widened, held.iter().any(|held| held.id == role))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tu_nhan_role_dong_thoi_voi_sua_role_khong_vuot_quyen_lau_dai() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (admin, session) = setup(&app, &services).await;
        let tenant = services.tenant.clone();
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        // Quyền nạp lúc xác thực mà quyền lâu dài không có.
        let stale = Principal::with_all_permissions(ada.id).in_tenant(tenant.id());
        for round in 0..ROUNDS {
            let name = format!("target-{round}");
            let role = target_role(&app, &admin, &name).await;
            let token = invite_self(&app, &services, &session, role).await;
            let widen = RoleInput {
                name,
                description: String::new(),
                permissions: vec!["auth.roles.read".to_owned(), "auth.delegations.read".to_owned()],
                grants: Vec::new(),
                denies: Vec::new(),
                requires_mfa: false,
            };
            let accept = json!({"token": token});
            let (accepted, widened) = tokio::join!(
                call(&app, "POST", "/invitations/accept", Some(&session), Some(accept)),
                async {
                    // Lệch giờ khởi động theo vòng: quét qua khe giữa lúc lần nhận đọc role và lúc nó ghi.
                    let delay = u64::try_from(round % 16).unwrap() * 400;
                    tokio::time::sleep(std::time::Duration::from_micros(delay)).await;
                    services.roles.update_as(&tenant, &stale, role, widen, None).await
                },
            );
            let (has_extra, held) = outcome(&services, ada.id, role).await;
            assert!(
                !(has_extra && held),
                "vòng {round}: ada giữ role vượt quyền lâu dài ({} {}; {:?})",
                accepted.0,
                accepted.2,
                widened.map(|_| ()).map_err(|error| error.code().to_owned())
            );
        }
    })
    .await
    .unwrap();
}
