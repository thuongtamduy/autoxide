//! Việc quản trị trên tài khoản người khác (`UserAdmin`): chốt "không tác động lên người quyền cao hơn" đọc bản vừa
//! commit, không bản sao trễ (`TestDatabase::freeze_reads`); xoá tài khoản và mở lại tài khoản bị khoá (nhân sự và
//! người dùng cuối) đòi xác nhận lại (step-up), REST và MCP như nhau; tool `list_users` lọc trạng thái và kèm role như
//! REST. Cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::RoleInput;
use crate::session::entity::RefreshTokenRow;
use crate::testing::Services;
use crate::user::NewUser;

async fn staff(services: &Services, email: &str) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: "Staff".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Người quản lý `low@example.com`: chỉ có `auth.users.manage` và `auth.users.read`; trả header `Authorization`.
async fn manager(app: &TestApp, services: &Services) -> String {
    let tenant = &services.tenant;
    let role = RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        grants: Vec::new(),
        name: "manager".to_owned(),
        description: String::new(),
        permissions: vec!["auth.users.manage".to_owned(), "auth.users.read".to_owned()],
    };
    let role = services.roles.create(tenant, Actor::system(), role).await.unwrap().id;
    let low = staff(services, "low@example.com").await;
    services.roles.set_user_roles(tenant, Actor::system(), low, vec![role]).await.unwrap();
    bearer(app, "low@example.com", PASSWORD).await
}

/// Quản trị viên `root@example.com` đăng nhập 20 phút trước: trả access token của phiên cũ (chưa có `Bearer `).
async fn stale_admin(app: &TestApp, services: &Services) -> String {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let body = json!({"email": "root@example.com", "password": PASSWORD});
    let (status, _, login) = call(app, "POST", "/login", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    let old = Timestamp::now() - Duration::from_mins(20);
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let body = json!({"refresh_token": login["data"]["refresh_token"]});
    let (status, _, renewed) = call(app, "POST", "/refresh", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    renewed["data"]["access_token"].as_str().unwrap().to_owned()
}

fn assert_refused(status: StatusCode, body: &Value, expected: (StatusCode, &str)) {
    assert_eq!((status, body["code"].as_str()), (expected.0, Some(expected.1)), "{body}");
}

#[tokio::test]
async fn chot_bao_trum_thay_role_vua_gan_du_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let low = manager(&app, &services).await;
        let bob = staff(&services, "bob@example.com").await;
        let low_id =
            services.users.find_by_email(&tenant, "low@example.com").await.unwrap().unwrap().id;
        let low_principal = services.roles.principal(&tenant, low_id).await.unwrap();

        test.freeze_reads(app.database()).await.unwrap();
        // Bob thành quản trị viên sau khi bản đọc đứng yên: chỉ bản vừa commit thấy.
        let write = tenant.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &tenant, bob).await.unwrap();
        write.commit().await.unwrap();

        let error = services.roles.require_covers(&tenant, &low_principal, bob).await.unwrap_err();
        assert_eq!(error.code(), "auth.target_has_more_permissions");
        let expected = (StatusCode::FORBIDDEN, "auth.target_has_more_permissions");
        let path = format!("/users/{bob}");
        let (status, _, body) =
            call(&app, "PATCH", &path, Some(&low), Some(json!({"disabled": true}))).await;
        assert_refused(status, &body, expected);
        let (status, _, body) = call(&app, "DELETE", &path, Some(&low), None).await;
        assert_refused(status, &body, expected);
        let sessions = format!("/users/{bob}/sessions");
        let (status, _, body) = call(&app, "DELETE", &sessions, Some(&low), None).await;
        assert_refused(status, &body, expected);
        let password = format!("/users/{bob}/password");
        let (status, _, body) =
            call(&app, "PUT", &password, Some(&low), Some(json!({"password": PASSWORD}))).await;
        assert_refused(status, &body, expected);
        let client = app.mcp(low.trim_start_matches("Bearer ")).await.unwrap();
        for name in ["auth.delete_user", "auth.end_user_sessions"] {
            let answer = client.call_tool(tool(name, json!({"id": bob}))).await.unwrap();
            assert_eq!(answer.is_error, Some(true), "{name}: {answer:?}");
            assert_eq!(
                answer.structured_content.unwrap()["code"],
                "auth.target_has_more_permissions",
                "{name}"
            );
        }
        client.cancel().await.unwrap();
        assert!(
            services
                .users
                .get_latest(&tenant, bob)
                .await
                .unwrap()
                .is_some_and(|user| user.is_active())
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_va_mo_lai_tai_khoan_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let bob = staff(&services, "bob@example.com").await;
        let carol = staff(&services, "carol@example.com").await;
        let ann =
            NewUser { email: "ann@example.com".to_owned(), name: "Ann".to_owned(), password: None };
        let ann = services.users.create_end_user(&tenant, Actor::system(), ann).await.unwrap().id;
        crate::user::entity_for_tests::disable(&tenant, bob).await;
        crate::user::entity_for_tests::disable(&tenant, ann).await;
        let stale = stale_admin(&app, &services).await;
        let old = format!("Bearer {stale}");
        let expected = (StatusCode::UNAUTHORIZED, "step_up_required");

        let enable = json!({"disabled": false});
        let (status, _, body) =
            call(&app, "PATCH", &format!("/users/{bob}"), Some(&old), Some(enable.clone())).await;
        assert_refused(status, &body, expected);
        let (status, _, body) =
            call(&app, "PATCH", &format!("/end-users/{ann}"), Some(&old), Some(enable.clone()))
                .await;
        assert_refused(status, &body, expected);
        let (status, _, body) =
            call(&app, "DELETE", &format!("/users/{carol}"), Some(&old), None).await;
        assert_refused(status, &body, expected);
        // Đổi tên, khoá thì không đòi.
        let rename = json!({"name": "Ann B"});
        let (status, _, body) =
            call(&app, "PATCH", &format!("/end-users/{ann}"), Some(&old), Some(rename)).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let client = app.mcp(&stale).await.unwrap();
        for (name, input) in [
            ("auth.update_end_user", json!({"id": ann, "disabled": false})),
            ("auth.update_user", json!({"id": bob, "disabled": false})),
            ("auth.delete_user", json!({"id": carol})),
        ] {
            let answer = client.call_tool(tool(name, input)).await.unwrap();
            assert_eq!(answer.is_error, Some(true), "{name}: {answer:?}");
            assert_eq!(answer.structured_content.unwrap()["code"], "step_up_required", "{name}");
        }
        client.cancel().await.unwrap();
        assert!(services.users.get_latest(&tenant, carol).await.unwrap().is_some());

        let proof = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&old), Some(proof)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let fresh = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, _, body) =
            call(&app, "PATCH", &format!("/end-users/{ann}"), Some(&fresh), Some(enable.clone()))
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _, body) =
            call(&app, "PATCH", &format!("/users/{bob}"), Some(&fresh), Some(enable)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _, body) =
            call(&app, "DELETE", &format!("/users/{carol}"), Some(&fresh), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_list_users_loc_trang_thai_va_kem_role() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let bob = staff(&services, "bob@example.com").await;
        crate::user::entity_for_tests::disable(&tenant, bob).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let session = bearer(&app, "root@example.com", PASSWORD).await;
        let client = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();

        let input = json!({"status": "disabled", "include": "roles"});
        let answer = client.call_tool(tool("auth.list_users", input)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let page = answer.structured_content.unwrap();
        let ids: Vec<&str> = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [bob.to_string().as_str()], "{page}");
        assert_eq!(page["data"][0]["roles"], json!([]), "{page}");

        let answer =
            client.call_tool(tool("auth.list_users", json!({"status": "active"}))).await.unwrap();
        let page = answer.structured_content.unwrap();
        let users = page["data"].as_array().unwrap();
        assert!(users.iter().all(|user| user["id"] != bob.to_string().as_str()), "{page}");
        assert!(users.iter().all(|user| user.get("roles").is_none_or(Value::is_null)), "{page}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
