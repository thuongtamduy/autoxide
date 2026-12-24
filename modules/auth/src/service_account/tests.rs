//! Tài khoản dịch vụ qua REST với module `auth` thật, trên cả SQLite và Postgres: vòng đời, key của nó, mọi đường của
//! người thật bị chặn, audit ghi đúng bên gọi.

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::RoleInput;
use crate::testing::Services;

mod keys;
mod pending;
mod races;

/// Role `name` cấp `permissions` (không đòi MFA trừ khi `mfa`).
pub(super) async fn role(services: &Services, name: &str, permissions: &[&str], mfa: bool) -> Uuid {
    let input = RoleInput {
        denies: Vec::new(),
        requires_mfa: mfa,
        grants: Vec::new(),
        name: name.to_owned(),
        description: String::new(),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
    };
    services.roles.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Quản trị viên `root@example.com` (role `admin`); trả id.
pub(super) async fn root(services: &Services) -> Uuid {
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap().id
}

/// Tạo tài khoản dịch vụ qua REST bằng `session`; trả id.
pub(super) async fn create(app: &autoxide_testkit::TestApp, session: &str, name: &str) -> String {
    let body = json!({"name": name});
    let (status, _, made) = call(app, "POST", "/service-accounts", Some(session), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

/// Gán `roles` ở nút gốc cho `user` qua REST.
pub(super) async fn give(
    app: &autoxide_testkit::TestApp,
    services: &Services,
    session: &str,
    user: &str,
    roles: &[Uuid],
) -> (StatusCode, Value) {
    let root = services.tenant.id().as_uuid();
    let body = json!({"memberships": [{"org_id": root, "role_ids": roles}]});
    let path = format!("/users/{user}/memberships");
    let (status, _, answer) = call(app, "PUT", &path, Some(session), Some(body)).await;
    (status, answer)
}

/// Tên event có chủ thể là tài khoản `id`, theo thứ tự ghi.
async fn events_of(services: &Services, id: &str) -> Vec<String> {
    let rows: Vec<(String,)> = services
        .tenant
        .db()
        .read_latest()
        .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant AND subject = :subject ORDER BY id")
        .bind("subject", format!("auth.user:{id}"))
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

#[tokio::test]
async fn vong_doi_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root_id = root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;

        let body = json!({"name": "  billing sync  "});
        let (status, headers, made) =
            call(&app, "POST", "/service-accounts", Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(made["data"]["name"], "billing sync");
        assert!(headers["location"].ends_with(&format!("/auth/service-accounts/{id}")));
        let (status, _, bad) =
            call(&app, "POST", "/service-accounts", Some(&boss), Some(json!({"name": " "}))).await;
        assert_eq!(
            (status, bad["errors"][0]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("name"))
        );

        // Danh sách người dùng chỉ có người thật; xem theo id thì thấy `kind`.
        let (status, _, users) = call(&app, "GET", "/users?limit=200", Some(&boss), None).await;
        assert_eq!(status, StatusCode::OK, "{users}");
        assert!(
            users["data"].as_array().unwrap().iter().all(|user| user["id"] != json!(id)),
            "{users}"
        );
        // Tìm kiếm chung: cùng tập với danh sách người dùng.
        let find = app.get("/api/v1/kernel/find?q=billing").header("authorization", &boss);
        let found = find.send().await.unwrap().json();
        assert_eq!(found["data"]["groups"], json!([]), "{found}");
        let (_, _, one) = call(&app, "GET", &format!("/users/{id}"), Some(&boss), None).await;
        assert_eq!(one["data"]["kind"], "service", "{one}");
        assert_eq!(one["data"]["has_password"], false);
        let (_, _, me) = call(&app, "GET", &format!("/users/{root_id}"), Some(&boss), None).await;
        assert_eq!(me["data"]["kind"], "person");
        let (status, _, list) = call(&app, "GET", "/service-accounts", Some(&boss), None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["data"][0]["id"], json!(id));

        // Đổi tên với If-Match.
        let path = format!("/service-accounts/{id}");
        let (_, headers, _) = call(&app, "GET", &path, Some(&boss), None).await;
        let etag = headers["etag"].to_owned();
        let renamed = autoxide_testkit::http::Method::PATCH;
        let answer = app
            .request(renamed, &format!("/api/v1/auth{path}"))
            .header("authorization", &boss)
            .header("if-match", &etag)
            .json(json!({"name": "billing"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let (status, _, stale) = call(&app, "GET", &path, Some(&boss), None).await;
        assert_eq!((status, stale["data"]["name"].as_str()), (StatusCode::OK, Some("billing")));

        // Việc chỉ dành cho người thật: mật khẩu, xoá qua `/users`.
        let password = json!({"password": "another long passphrase 42"});
        let (status, _, refused) =
            call(&app, "PUT", &format!("/users/{id}/password"), Some(&boss), Some(password)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("auth.not_a_person"))
        );
        let (status, _, refused) =
            call(&app, "DELETE", &format!("/users/{id}"), Some(&boss), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("auth.not_a_person"))
        );
        // Xem như: không có gì để xem.
        let view = json!({"target_user_id": id});
        let (status, _, refused) = call(&app, "POST", "/view-as", Some(&boss), Some(view)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("auth.not_a_person")),
            "{refused}"
        );
        // Không có email: đăng nhập, đặt lại mật khẩu với email rỗng không trúng nó.
        let login = json!({"email": "", "password": "another long passphrase 42"});
        let (status, _, _) = call(&app, "POST", "/login", None, Some(login)).await;
        assert_ne!(status, StatusCode::OK);
        assert!(services.users.find_by_email(&services.tenant, "").await.unwrap().is_none());

        // Đường của tài khoản dịch vụ với id người thật: như không có.
        let (status, _, missing) =
            call(&app, "DELETE", &format!("/service-accounts/{root_id}"), Some(&boss), None).await;
        assert_eq!(
            (status, missing["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("auth.service_account_not_found"))
        );
        let (status, _, _) =
            call(&app, "GET", &format!("/service-accounts/{root_id}/api-keys"), Some(&boss), None)
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _, _) = call(&app, "DELETE", &path, Some(&boss), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, gone) = call(&app, "GET", &path, Some(&boss), None).await;
        assert_eq!(
            (status, gone["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("auth.service_account_not_found"))
        );
        // Cùng một mili giây thì thứ tự id không chắc: so tập.
        let mut seen = events_of(&services, &id).await;
        seen.sort();
        assert_eq!(
            seen,
            [
                "auth.access_revoked",
                "auth.service_account_created",
                "auth.service_account_deleted",
                "auth.service_account_updated",
                "auth.user_deleted"
            ]
        );
    })
    .await
    .unwrap();
}

/// Không giữ role `admin` hay role đòi MFA, ở mọi đường gán; role thường thì được, và không chiếm ghế.
#[tokio::test]
async fn khong_giu_role_admin_hay_role_doi_mfa() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let id = create(&app, &boss, "sync").await;
        let admin = crate::role::role_by_name(&services.tenant, "admin").await.unwrap().unwrap();
        let mfa = role(&services, "strict", &["auth.users.read"], true).await;
        let reader = role(&services, "reader", &["auth.users.read"], false).await;

        let (status, refused) = give(&app, &services, &boss, &id, &[reader, admin]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "auth.service_account_role_not_allowed");
        assert_eq!(refused["errors"].as_array().unwrap().len(), 1, "{refused}");
        assert_eq!(refused["errors"][0]["field"], "memberships[0].role_ids");
        let (status, refused) = give(&app, &services, &boss, &id, &[mfa]).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("auth.service_account_role_not_allowed"))
        );
        let body = json!({"role_ids": [admin]});
        let (status, _, refused) =
            call(&app, "PUT", &format!("/users/{id}/roles"), Some(&boss), Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("auth.service_account_role_not_allowed"))
        );

        let (status, answer) = give(&app, &services, &boss, &id, &[reader]).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // Không chiếm ghế: bộ đếm đối soát của gói không đếm nó.
        use autoxide_kernel::unstable::entitlement::UsageCounter as _;
        let seats = crate::role::MemberCounter.count(&services.tenant).await.unwrap();
        assert_eq!(seats, 1, "chỉ root");
    })
    .await
    .unwrap();
}

/// Đếm quản trị viên (admin cuối, danh sách nhận thông báo) không bao giờ tính tài khoản dịch vụ — kể cả khi dữ liệu
/// bị ghi vòng qua service.
#[tokio::test]
async fn admin_cuoi_khong_tinh_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root_id = root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let id: Uuid = create(&app, &boss, "sync").await.parse().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        crate::role::grant_admin(&transaction, &tenant, id).await.unwrap();
        transaction.commit().await.unwrap();

        let admins =
            crate::api::TenantAdmins::admins(services.users.as_ref(), &tenant).await.unwrap();
        assert_eq!(admins.iter().map(|user| user.id).collect::<Vec<_>>(), [root_id]);
        let disable = crate::user::UserChanges { disabled: Some(true), ..Default::default() };
        let refused = services
            .users
            .update(&tenant, Actor::system(), root_id, disable, None)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.last_admin");
    })
    .await
    .unwrap();
}

/// Cách ly khách: tài khoản dịch vụ của khách khác như không có, ở mọi việc.
#[tokio::test]
async fn khach_khac_khong_thay() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::tenancy::{TenantContext, TenantId};
        use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
        let services = crate::testing::services(test).await;
        let a = services.tenant.clone();
        let b = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let accounts = super::ServiceAccounts { users: &services.users, roles: &services.roles };
        let boss_b = autoxide_kernel::access::Principal::new(
            Uuid::now_v7(),
            ["auth.service_accounts.manage".to_owned(), "auth.service_accounts.read".to_owned()],
        )
        .in_tenant(b.id());
        let theirs = accounts.create(&b, &boss_b, "theirs".to_owned()).await.unwrap();
        let root_id = root(&services).await;
        let boss = services.roles.principal(&a, root_id).await.unwrap();
        let not_found = |error: autoxide_kernel::error::Error| {
            assert_eq!(error.code(), "auth.service_account_not_found", "{error:?}");
        };
        not_found(accounts.get(&a, &boss, theirs.id).await.unwrap_err());
        let changes = super::ServiceAccountChanges { disabled: Some(true), ..Default::default() };
        not_found(accounts.update(&a, &boss, theirs.id, changes, None).await.unwrap_err());
        not_found(accounts.delete(&a, &boss, theirs.id, None).await.unwrap_err());
        let page = autoxide_kernel::pagination::PageRequest::first(
            50,
            autoxide_kernel::pagination::Order::Desc,
        );
        assert!(accounts.list(&a, &boss, &page).await.unwrap().data.is_empty());
        let key = keys::new_key(&["auth.users.read"]);
        not_found(
            services
                .api_keys
                .create_for_service_account(&a, &boss, theirs.id, key)
                .await
                .unwrap_err(),
        );
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service với REST: tạo, xem, liệt kê, đổi tên / khoá.
#[tokio::test]
async fn tool_mcp_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        use autoxide_testkit::tool;
        let (app, services) = app(test).await;
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let client = app.mcp(boss.trim_start_matches("Bearer ")).await.unwrap();
        let ok = |answer: &autoxide_testkit::mcp::CallToolResult| {
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            answer.structured_content.clone().unwrap()
        };
        let made = client
            .call_tool(tool("auth.create_service_account", json!({"name": "sync"})))
            .await
            .unwrap();
        let made = ok(&made);
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let got =
            client.call_tool(tool("auth.get_service_account", json!({"id": id}))).await.unwrap();
        assert_eq!(ok(&got)["data"]["name"], "sync");
        let listed = client.call_tool(tool("auth.list_service_accounts", json!({}))).await.unwrap();
        assert_eq!(ok(&listed)["data"][0]["id"], json!(id));
        let changed = json!({"id": id, "name": "sync 2", "disabled": true});
        let changed = client.call_tool(tool("auth.update_service_account", changed)).await.unwrap();
        let changed = ok(&changed);
        assert_eq!(changed["data"]["name"], "sync 2");
        assert!(changed["data"]["disabled_at"].is_string());
        // Người dùng thường qua `update_user`: không đụng được tài khoản dịch vụ.
        let refused = client
            .call_tool(tool("auth.update_user", json!({"id": id, "name": "x"})))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(refused.structured_content.unwrap()["code"], "auth.not_a_person");
    })
    .await
    .unwrap();
}

/// Role tài khoản dịch vụ đang giữ không bật được `requires_mfa` (nó mất quyền lặng lẽ); role không ai như vậy giữ thì
/// được. Lỗi role cấm báo cùng các lỗi đầu vào khác.
#[tokio::test]
async fn role_dang_giu_khong_bat_duoc_mfa() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let id = create(&app, &boss, "sync").await;
        let reader = role(&services, "reader", &["auth.users.read"], false).await;
        let other = role(&services, "other", &["auth.users.read"], false).await;
        let (status, answer) = give(&app, &services, &boss, &id, &[reader]).await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        let strict = |name: &str| json!({"name": name, "description": "", "permissions": ["auth.users.read"], "requires_mfa": true});
        let (status, _, refused) =
            call(&app, "PUT", &format!("/roles/{reader}"), Some(&boss), Some(strict("reader"))).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("auth.role_held_by_service_account")),
            "{refused}"
        );
        let (status, _, changed) =
            call(&app, "PUT", &format!("/roles/{other}"), Some(&boss), Some(strict("other"))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");

        // Role đòi MFA và nút không có trong cùng một lần gán: một lỗi đầu vào gồm cả hai.
        let root_unit = services.tenant.id().as_uuid();
        let body = json!({"memberships": [
            {"org_id": root_unit, "role_ids": [other]},
            {"org_id": Uuid::now_v7(), "role_ids": [reader]}
        ]});
        let path = format!("/users/{id}/memberships");
        let (status, _, refused) = call(&app, "PUT", &path, Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let fields: Vec<&str> = refused["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"memberships[0].role_ids"), "{refused}");
        assert!(fields.iter().any(|field| field.starts_with("memberships[1].")), "{refused}");
    })
    .await
    .unwrap();
}

/// Tài khoản dịch vụ không có email: gửi lại thư xác minh cho nó là 409 `auth.not_a_person`, không phải lỗi gửi thư.
#[tokio::test]
async fn gui_lai_thu_xac_minh_cho_tai_khoan_dich_vu_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let id = create(&app, &boss, "billing sync").await;

        let path = format!("/users/{id}/email/verification");
        let (status, _, problem) = call(&app, "POST", &path, Some(&boss), None).await;

        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "auth.not_a_person", "{problem}");
    })
    .await
    .unwrap();
}
