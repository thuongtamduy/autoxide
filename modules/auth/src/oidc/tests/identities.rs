//! Liên kết đăng nhập ngoài của một tài khoản qua REST: email chính đã xác minh của GitHub, gỡ cách đăng nhập cuối bị
//! chặn, liên kết khi đã đăng nhập, xuất và xoá identity cùng tài khoản. Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn github_lay_email_chinh_da_xac_minh() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let roles = app.get("/api/v1/auth/roles").token(&admin).send().await.unwrap().json();
        let role = roles["data"].as_array().unwrap()[0]["id"].clone();
        // GitHub Enterprise Server giả: `issuer` là địa chỉ gốc.
        let body = json!({
            "slug": "github", "kind": "github", "name": "GitHub", "issuer": fake.base(),
            "client_id": CLIENT_ID, "client_secret": "s3cret", "redirect_uris": [REDIRECT],
            "allow_signup": true, "default_role_id": role,
        });
        provider(&app, &admin, body).await;
        *fake.github.lock().unwrap() = json!({
            "user": {"id": 4242, "login": "octo", "name": null},
            "emails": [
                {"email": "octo@example.com", "primary": true, "verified": false},
                {"email": "other@example.com", "primary": false, "verified": true},
            ],
        });
        // Email chính chưa xác minh: không dùng email phụ thay.
        let (_, body) = sign_in(&app, &fake, "github", json!({})).await;
        assert_eq!(body["code"], "auth.oidc_email_unverified", "{body}");
        fake.github.lock().unwrap()["emails"][0]["verified"] = json!(true);
        let (status, body) = sign_in(&app, &fake, "github", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let account = me(&app, body["data"]["access_token"].as_str().unwrap()).await;
        assert_eq!(
            (account["email"].as_str(), account["name"].as_str()),
            (Some("octo@example.com"), Some("octo"))
        );
        let user = uuid::Uuid::parse_str(account["id"].as_str().unwrap()).unwrap();
        let linked = crate::oidc::identity::for_user(&services.tenant, user).await.unwrap();
        assert_eq!(linked[0].subject, "4242");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_cach_dang_nhap_cuoi_bi_chan_va_lien_ket_khi_da_dang_nhap() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let roles = app.get("/api/v1/auth/roles").token(&admin).send().await.unwrap().json();
        let mut body = oidc_body(&fake, "idp", true);
        body["default_role_id"] = roles["data"].as_array().unwrap()[0]["id"].clone();
        provider(&app, &admin, body).await;
        provider(&app, &admin, oidc_body(&fake, "second", false)).await;
        // Tài khoản tạo bằng nhà cung cấp: không mật khẩu, không passkey.
        let (_, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-1", "grace@example.com", true))
                .await;
        let access = body["data"]["access_token"].as_str().unwrap().to_owned();
        let linked =
            app.get("/api/v1/auth/me/identities").token(&access).send().await.unwrap().json();
        let id = linked["data"][0]["id"].as_str().unwrap().to_owned();
        let response =
            app.delete(&format!("/api/v1/auth/me/identities/{id}")).token(&access).send();
        let response = response.await.unwrap();
        assert_eq!(response.status_code(), StatusCode::CONFLICT);
        assert_eq!(response.json()["code"], "auth.identity_last_method");

        // Liên kết nhà cung cấp thứ hai khi đã đăng nhập (xác nhận bằng token reauth qua mail —
        // tài khoản không có mật khẩu).
        let user = uuid::Uuid::parse_str(me(&app, &access).await["id"].as_str().unwrap()).unwrap();
        let tenant = services.tenant.clone();
        let link_start = async |access: &str| {
            let proof = crate::reauth::Proof::EmailLink;
            let language = autoxide_kernel::i18n::Language::En;
            services.reauth.issue(&tenant, user, proof, language).await.unwrap();
            let reauth_token = crate::testing::last_token(&services);
            let body = json!({"redirect_uri": REDIRECT, "reauth_token": reauth_token});
            let request = app.post("/api/v1/auth/me/identities/second/start").token(access);
            let response = request.json(body).send().await.unwrap();
            assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
            started(&response.json())
        };
        // Lượt liên kết không dùng được để đăng nhập.
        let query = link_start(&access).await;
        let code =
            approve(&fake, &query, claims(&fake, "second", "z-1", "grace@example.com", true));
        let (status, body) = callback(&app, "second", &code, &query).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("auth.oidc_state_invalid"))
        );
        let query = link_start(&access).await;
        let code =
            approve(&fake, &query, claims(&fake, "second", "z-1", "grace@example.com", true));
        let response = app
            .post("/api/v1/auth/me/identities/second/callback")
            .token(&access)
            .json(finish_body(&code, &query))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
        assert_eq!(response.json()["data"]["provider"], "second");
        // Còn cách khác: gỡ được.
        let response =
            app.delete(&format!("/api/v1/auth/me/identities/{id}")).token(&access).send();
        assert_eq!(response.await.unwrap().status_code(), StatusCode::NO_CONTENT);
        let linked =
            app.get("/api/v1/auth/me/identities").token(&access).send().await.unwrap().json();
        assert_eq!(linked["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_va_xoa_identity_cung_tai_khoan() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let roles = app.get("/api/v1/auth/roles").token(&admin).send().await.unwrap().json();
        let mut body = oidc_body(&fake, "idp", true);
        body["default_role_id"] = roles["data"].as_array().unwrap()[0]["id"].clone();
        provider(&app, &admin, body).await;
        let (_, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-1", "grace@example.com", true))
                .await;
        let access = body["data"]["access_token"].as_str().unwrap().to_owned();
        let export = app.get("/api/v1/auth/me/export").token(&access).send().await.unwrap().json();
        let identities = export["data"]["auth"]["identities"].clone();
        assert_eq!(identities[0]["subject"], "s-1", "{export}");
        assert_eq!(identities[0]["email"], "grace@example.com");
        let user = uuid::Uuid::parse_str(me(&app, &access).await["id"].as_str().unwrap()).unwrap();
        let tenant = services.tenant.clone();
        services.users.delete(&tenant, Actor::system(), user).await.unwrap();
        assert!(crate::oidc::identity::for_user(&tenant, user).await.unwrap().is_empty());
        // Danh tính cũ đăng nhập lại: không còn liên kết, coi như người mới.
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-1", "grace@example.com", true))
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_ne!(
            me(&app, body["data"]["access_token"].as_str().unwrap()).await["id"],
            json!(user)
        );
    })
    .await
    .unwrap();
}
