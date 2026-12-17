//! Quản trị nhà cung cấp đăng nhập qua REST: không trả secret, provider của khách này không dùng được ở khách khác,
//! không tự gộp vào tài khoản quyền cao hơn người cấu hình. Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn quan_tri_nha_cung_cap_khong_tra_secret() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, _, admin) = app(test, true).await;
        let created = provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        assert_eq!(created["has_secret"], true);
        assert!(created.get("client_secret").is_none(), "{created}");
        let id = created["id"].as_str().unwrap();
        // Trùng slug.
        let response = app
            .post("/api/v1/auth/oidc-providers")
            .token(&admin)
            .json(oidc_body(&fake, "idp", false))
            .send();
        assert_eq!(response.await.unwrap().json()["code"], "auth.oidc_slug_taken");
        // Người không có `auth.oidc.manage`.
        let ada = token(&app, "ada@example.com").await;
        let response = app.get("/api/v1/auth/oidc-providers").token(&ada).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
        // Sửa: tắt thì không còn trong danh sách công khai.
        let response = app
            .request(Method::PATCH, &format!("/api/v1/auth/oidc-providers/{id}"))
            .token(&admin)
            .json(json!({"enabled": false, "name": "Renamed"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        assert_eq!(response.json()["data"]["name"], "Renamed");
        let public = app.get("/api/v1/auth/oidc/providers").send().await.unwrap().json();
        assert_eq!(public["data"], json!([]));
        let response =
            app.delete(&format!("/api/v1/auth/oidc-providers/{id}")).token(&admin).send();
        assert_eq!(response.await.unwrap().status_code(), StatusCode::NO_CONTENT);
        let response = app.get(&format!("/api/v1/auth/oidc-providers/{id}")).token(&admin).send();
        assert_eq!(response.await.unwrap().json()["code"], "auth.oidc_provider_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn provider_cua_khach_a_khong_dung_duoc_o_khach_b() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .setting("AUTOXIDE_AUTH_OIDC", "true")
            .setting("AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS", "true")
            .tenant("a")
            .tenant("b")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let root = NewUser {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&a, Actor::system(), root, true).await.unwrap();
        crate::testing::admin_without_mfa(&a).await;
        let login = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "a")
            .json(json!({"email": "root@example.com", "password": PASSWORD}))
            .send()
            .await
            .unwrap()
            .json();
        let admin = login["data"]["access_token"].as_str().unwrap().to_owned();
        let response = app
            .post("/api/v1/auth/oidc-providers")
            .header("autoxide-tenant", "a")
            .token(&admin)
            .json(oidc_body(&fake, "idp", true))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
        // Khách `b` không thấy, không bắt đầu được.
        let public = app.get("/api/v1/auth/oidc/providers").header("autoxide-tenant", "b").send();
        assert_eq!(public.await.unwrap().json()["data"], json!([]));
        let response = app
            .post("/api/v1/auth/oidc/idp/start")
            .header("autoxide-tenant", "b")
            .json(json!({"redirect_uri": REDIRECT}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.json()["code"], "auth.oidc_provider_not_found");
        // `state` của khách `a` mang sang khách `b`: không dùng được.
        let query = start(&app, "idp", Some("a")).await;
        let code = approve(&fake, &query, claims(&fake, "idp", "s-1", "g@example.com", true));
        let response = app
            .post("/api/v1/auth/oidc/idp/callback")
            .header("autoxide-tenant", "b")
            .json(finish_body(&code, &query))
            .send()
            .await
            .unwrap();
        assert_eq!(response.json()["code"], "auth.oidc_state_invalid");
    })
    .await
    .unwrap();
}

/// Nhà cung cấp do người chỉ có `auth.oidc.manage` cấu hình không tự gộp vào tài khoản có quyền
/// cao hơn người đó; tài khoản không có permission nào thì vẫn gộp theo email đã xác minh.
#[tokio::test]
async fn khong_tu_gop_tai_khoan_quyen_cao_hon_nguoi_cau_hinh() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "sso".to_owned(),
            description: String::new(),
            permissions: vec!["auth.oidc.manage".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
        let manager = NewUser {
            email: "sso@example.com".to_owned(),
            name: "SSO".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
        let root_unit = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let boss = autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::now_v7())
            .in_tenant(tenant.id());
        services
            .roles
            .set_memberships(&tenant, &boss, manager.id, vec![(root_unit, vec![role.id])])
            .await
            .unwrap();
        let manager_token = token(&app, "sso@example.com").await;
        provider(&app, &manager_token, oidc_body(&fake, "idp", false)).await;
        for email in ["root@example.com", "ada@example.com"] {
            let user = services.users.find_by_email(&tenant, email).await.unwrap().unwrap();
            let transaction = tenant.db().begin_write().await.unwrap();
            services
                .users
                .apply_verified_email(&transaction, user.id, email, Timestamp::now())
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-root", "root@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required");
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-ada", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
