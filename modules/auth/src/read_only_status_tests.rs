//! Khách chỉ đọc theo trạng thái khách (cờ `read_only` do nhân sự nền tảng đặt, như lúc dời database hay sao lưu): mọi
//! đường đăng nhập vào tài khoản đã có xử lý như nhau — mật khẩu, link đăng nhập, làm mới phiên đều được, dù request có
//! nêu khách (header) hay không (khách lấy từ token); việc đổi dữ liệu của khách (nhận tài khoản chưa xác minh) bị từ
//! chối `tenant_read_only`. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

use crate::http::test_support::PASSWORD;
use crate::read_only_tests::TENANT;
use crate::user::NewUser;

/// App với khách `alpha`, nhân sự nền tảng `ops` (đặt cờ chỉ đọc), `boss@alpha.example` (email đã xác minh) và
/// `fresh@alpha.example` (chưa xác minh) ở `alpha`.
async fn setup(test: &TestDatabase) -> (TestApp, crate::testing::Services) {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
        .setting("AUTOXIDE_AUTH_LOGIN_LINK", "true")
        .user("ops", 1, &["kernel.tenants.read", "kernel.tenants.manage"])
        .tenant(TENANT)
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant(TENANT).await.unwrap();
    for (email, name) in [("boss@alpha.example", "Boss"), ("fresh@alpha.example", "Fresh")] {
        let user = NewUser {
            email: email.to_owned(),
            name: name.to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&tenant, Actor::system(), user).await.unwrap();
    }
    let boss = services.users.find_by_email(&tenant, "boss@alpha.example").await.unwrap().unwrap();
    crate::user::entity_for_tests::verify_email(&tenant, boss.id).await;
    (app, services)
}

/// Đặt / gỡ cờ chỉ đọc của khách `alpha` bằng API quản lý khách.
async fn set_read_only(app: &TestApp, read_only: bool) {
    let id = app.tenant(TENANT).await.unwrap().id();
    let response = app
        .patch(&format!("/api/v1/kernel/tenants/{id}"))
        .token("ops")
        .json(json!({"read_only": read_only}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    assert_eq!(app.tenant(TENANT).await.unwrap().read_only(), read_only);
}

/// `POST` tới `uri` với `body`, kèm header khách khi `with_tenant`.
async fn post(app: &TestApp, uri: &str, body: Value, with_tenant: bool) -> (StatusCode, Value) {
    let mut request = app.post(uri);
    if with_tenant {
        request = request.header("autoxide-tenant", TENANT);
    }
    let response = request.json(body).send().await.unwrap();
    let body = if response.body().is_empty() { Value::Null } else { response.json() };
    (response.status_code(), body)
}

/// Xin link gắn thiết bị cho `email` (kèm header khách; gắn thiết bị nên mỗi lần một mail mới), chạy job gửi mail:
/// trả thân `POST /login/link/confirm` (token trong mail + `device_secret`).
async fn request_link(app: &TestApp, services: &crate::testing::Services, email: &str) -> Value {
    let body = json!({"email": email, "bind_device": true});
    let (status, body) = post(app, "/api/v1/auth/login/link", body, true).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
    let token = crate::read_only_tests::link_token(services);
    json!({"token": token, "device_secret": body["data"]["device_secret"]})
}

#[tokio::test]
async fn khach_chi_doc_moi_duong_dang_nhap_nhu_nhau() {
    TestDatabase::run(async |test| {
        let (app, services) = setup(test).await;
        let unverified = request_link(&app, &services, "fresh@alpha.example").await;
        set_read_only(&app, true).await;

        // Mật khẩu: như trước.
        let login = json!({"email": "boss@alpha.example", "password": PASSWORD});
        let (status, body) = post(&app, "/api/v1/auth/login", login, true).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let refresh = body["data"]["refresh_token"].as_str().unwrap().to_owned();
        let (status, body) =
            post(&app, "/api/v1/auth/refresh", json!({"refresh_token": refresh}), true).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Link đăng nhập: xin và mở được, có header khách hay không.
        for with_tenant in [true, false] {
            let token = request_link(&app, &services, "boss@alpha.example").await;
            let confirm = "/api/v1/auth/login/link/confirm";
            let (status, body) = post(&app, confirm, token, with_tenant).await;
            assert_eq!(status, StatusCode::OK, "header khách: {with_tenant}: {body}");
        }

        // Nhận tài khoản chưa xác minh là đổi dữ liệu khách: từ chối như nhau, link còn nguyên.
        for with_tenant in [true, false] {
            let confirm = "/api/v1/auth/login/link/confirm";
            let (status, body) = post(&app, confirm, unverified.clone(), with_tenant).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("tenant_read_only")),
                "header khách: {with_tenant}: {body}"
            );
        }
        let tenant = app.tenant(TENANT).await.unwrap();
        let fresh =
            services.users.find_by_email(&tenant, "fresh@alpha.example").await.unwrap().unwrap();
        assert!(fresh.email_verified_at.is_none(), "không nhận tài khoản khi khách chỉ đọc");

        // Xoá tài khoản của chính mình là quyền của người đó: vẫn được.
        let user = NewUser {
            email: "leaver@alpha.example".to_owned(),
            name: "Leaver".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create(&tenant, Actor::system(), user).await.unwrap();
        let login = json!({"email": "leaver@alpha.example", "password": PASSWORD});
        let (status, body) = post(&app, "/api/v1/auth/login", login, true).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let token = body["data"]["access_token"].as_str().unwrap();
        let answer = app
            .post("/api/v1/auth/me/reauth")
            .header("authorization", &format!("Bearer {token}"))
            .json(json!({"method": "password", "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let token = answer.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let request = app
            .request(Method::DELETE, "/api/v1/auth/me")
            .header("authorization", &format!("Bearer {token}"));
        let answer = request.json(json!({"current_password": PASSWORD})).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());

        // Nhân sự xoá tài khoản theo yêu cầu của người đó: REST và tool MCP; việc quản trị khác vẫn bị chặn.
        let admin = NewUser {
            email: "admin@alpha.example".to_owned(),
            name: "Admin".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        crate::testing::admin_without_mfa(&tenant).await;
        services.users.create_with_roles(&tenant, Actor::system(), admin, true).await.unwrap();
        let mut asked = Vec::new();
        for email in ["one@alpha.example", "two@alpha.example"] {
            let user =
                NewUser { email: email.to_owned(), name: "Asked".to_owned(), password: None };
            asked.push(services.users.create(&tenant, Actor::system(), user).await.unwrap().id);
        }
        let login = json!({"email": "admin@alpha.example", "password": PASSWORD});
        let (status, body) = post(&app, "/api/v1/auth/login", login, true).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let token = body["data"]["access_token"].as_str().unwrap();
        let path = format!("/api/v1/auth/users/{}", asked[0]);
        let rename = app.request(Method::PATCH, &path).token(token).json(json!({"name": "X"}));
        let answer = rename.send().await.unwrap();
        assert_eq!(answer.json()["code"], "tenant_read_only", "{}", answer.text());
        let answer = app.request(Method::DELETE, &path).token(token).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());
        let client = app.mcp(token).await.unwrap();
        let id = json!({"id": asked[1]});
        let answer = client.call_tool(tool("auth.end_user_sessions", id.clone())).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "tenant_read_only");
        let answer = client.call_tool(tool("auth.delete_user", id)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        // Người dùng cuối: như nhân sự.
        let mut asked = Vec::new();
        for email in ["buyer1@example.com", "buyer2@example.com"] {
            let user =
                NewUser { email: email.to_owned(), name: "Asked".to_owned(), password: None };
            let user = services.users.create_end_user(&tenant, Actor::system(), user).await;
            asked.push(user.unwrap().id);
        }
        let path = format!("/api/v1/auth/end-users/{}", asked[0]);
        let rename = app.request(Method::PATCH, &path).token(token).json(json!({"name": "X"}));
        let answer = rename.send().await.unwrap();
        assert_eq!(answer.json()["code"], "tenant_read_only", "{}", answer.text());
        let answer = app.request(Method::DELETE, &path).token(token).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());
        let id = json!({"id": asked[1]});
        let answer = client.call_tool(tool("auth.delete_end_user", id)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        for id in asked {
            assert!(services.users.get_latest(&tenant, id).await.unwrap().is_none());
        }
        client.cancel().await.unwrap();
        for email in ["one@alpha.example", "two@alpha.example"] {
            assert!(services.users.find_by_email(&tenant, email).await.unwrap().is_none());
        }

        set_read_only(&app, false).await;
        let confirm = "/api/v1/auth/login/link/confirm";
        let (status, body) = post(&app, confirm, unverified, true).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
