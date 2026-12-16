//! Khách chỉ đọc (theo gói), khách lấy từ `state` (callback không nêu khách): đăng nhập bằng liên kết có sẵn vẫn được,
//! tạo tài khoản mới hay tự liên kết theo email đã xác minh thì `tenant_read_only`. Cả SQLite và Postgres.

use std::sync::atomic::Ordering;

use super::*;
use crate::read_only_tests::{Plan, TENANT};
use autoxide_kernel::unstable::entitlement::Entitlements;

async fn sign_in_at(app: &TestApp, fake: &Fake, claims: Value) -> (StatusCode, Value) {
    let query = start(app, "staff", Some(TENANT)).await;
    let code = approve(fake, &query, claims);
    callback(app, "staff", &code, &query).await
}

#[tokio::test]
async fn khach_chi_doc_dang_nhap_duoc_khong_tao_tai_khoan_moi() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let plan = Arc::new(Plan::default());
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let provided: Arc<dyn Entitlements> = plan.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .setting("AUTOXIDE_AUTH_OIDC", "true")
            .setting("AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS", "true")
            .tenant(TENANT)
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn Entitlements>(provided)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant(TENANT).await.unwrap();
        let root = NewUser {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), root, true).await.unwrap();
        crate::testing::admin_without_mfa(&tenant).await;
        let body = json!({"email": "root@example.com", "password": PASSWORD});
        let response = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", TENANT)
            .json(body)
            .send()
            .await
            .unwrap();
        let admin = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let roles = app
            .get("/api/v1/auth/roles")
            .header("autoxide-tenant", TENANT)
            .token(&admin)
            .send()
            .await
            .unwrap()
            .json();
        let mut body = oidc_body(&fake, "staff", true);
        body["default_role_id"] = roles["data"].as_array().unwrap()[0]["id"].clone();
        body["allowed_email_domains"] = json!(["example.com"]);
        let response = app
            .post("/api/v1/auth/oidc-providers")
            .header("autoxide-tenant", TENANT)
            .token(&admin)
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());

        let grace = || claims(&fake, "staff", "s-1", "grace@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, grace()).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        plan.locked.store(true, Ordering::SeqCst);
        let (status, body) = sign_in_at(&app, &fake, grace()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let eve = claims(&fake, "staff", "s-2", "eve@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, eve).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only")),
            "{body}"
        );
        assert!(services.users.find_by_email(&tenant, "eve@example.com").await.unwrap().is_none());

        // Tự liên kết (email đã xác minh ở cả hai phía) là ghi liên kết mới: bị chặn, không liên kết nào được tạo;
        // khách ghi được lại thì cùng lần đăng nhập đó liên kết và vào được.
        let root =
            services.users.find_by_email(&tenant, "root@example.com").await.unwrap().unwrap();
        crate::user::entity_for_tests::verify_email(&tenant, root.id).await;
        let own = || claims(&fake, "staff", "s-3", "root@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, own()).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only")),
            "{body}"
        );
        let linked = crate::oidc::identity::for_user(&tenant, root.id).await.unwrap();
        assert!(linked.is_empty(), "không tạo liên kết khi khách chỉ đọc: {linked:?}");

        plan.locked.store(false, Ordering::SeqCst);
        let (status, body) = sign_in_at(&app, &fake, own()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let linked = crate::oidc::identity::for_user(&tenant, root.id).await.unwrap();
        assert_eq!(linked.len(), 1);
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc theo trạng thái khách (cờ do nhân sự nền tảng đặt): bắt đầu đăng nhập kèm header khách và đăng nhập
/// bằng liên kết có sẵn vẫn được, như đăng nhập bằng mật khẩu; tạo tài khoản mới thì `tenant_read_only`.
#[tokio::test]
async fn khach_chi_doc_theo_trang_thai_dang_nhap_duoc_khong_tao_tai_khoan() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .setting("AUTOXIDE_AUTH_OIDC", "true")
            .setting("AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS", "true")
            .setting("AUTOXIDE_AUTH_SELF_REGISTRATION", "true")
            .user("ops", 1, &["kernel.tenants.read", "kernel.tenants.manage"])
            .tenant(TENANT)
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant(TENANT).await.unwrap();
        let root = NewUser {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), root, true).await.unwrap();
        crate::testing::admin_without_mfa(&tenant).await;
        let login = json!({"email": "root@example.com", "password": PASSWORD});
        let response = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", TENANT)
            .json(login)
            .send()
            .await
            .unwrap();
        let admin = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let response = app
            .post("/api/v1/auth/oidc-providers")
            .header("autoxide-tenant", TENANT)
            .token(&admin)
            .json(oidc_body(&fake, "staff", true))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
        let grace = || claims(&fake, "staff", "s-1", "grace@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, grace()).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let id = tenant.id();
        let read_only = |value: bool| {
            app.patch(&format!("/api/v1/kernel/tenants/{id}"))
                .token("ops")
                .json(json!({"read_only": value}))
                .send()
        };
        assert_eq!(read_only(true).await.unwrap().status_code(), StatusCode::OK);
        assert!(app.tenant(TENANT).await.unwrap().read_only());
        let (status, body) = sign_in_at(&app, &fake, grace()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let eve = claims(&fake, "staff", "s-2", "eve@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, eve).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only")),
            "{body}"
        );
        assert!(services.users.find_by_email(&tenant, "eve@example.com").await.unwrap().is_none());

        assert_eq!(read_only(false).await.unwrap().status_code(), StatusCode::OK);
        let eve = claims(&fake, "staff", "s-2", "eve@example.com", true);
        let (status, body) = sign_in_at(&app, &fake, eve).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
