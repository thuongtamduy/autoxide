//! Tự liên kết nhà cung cấp đăng nhập khi đã đăng nhập: phiên kết thúc giữa lúc xác thực request và lúc ghi (quản trị
//! viên đăng xuất mọi phiên, đặt lại mật khẩu) thì không thêm liên kết — liên kết là cửa vào bền. Bản đọc trễ còn thấy
//! phiên sống, như khi lần kết thúc commit ngay sau bước xác thực. Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn phien_ket_thuc_giua_chung_thi_khong_them_lien_ket() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        provider(&app, &admin, oidc_body(&fake, "second", false)).await;
        let tenant = services.tenant.clone();
        let login = json!({"email": "ada@example.com", "password": PASSWORD});
        let response = app.post("/api/v1/auth/login").json(login).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let access = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let user = uuid::Uuid::parse_str(me(&app, &access).await["id"].as_str().unwrap()).unwrap();
        let body = json!({"redirect_uri": REDIRECT, "current_password": PASSWORD});
        let request = app.post("/api/v1/auth/me/identities/second/start").token(&access);
        let response = request.json(body).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let url = response.json()["data"]["authorization_url"].as_str().unwrap().to_owned();
        let query: HashMap<String, String> = reqwest::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        let code = approve(&fake, &query, claims(&fake, "second", "z-1", "ada@example.com", true));

        test.freeze_reads(app.database()).await.unwrap();
        let ended = app.delete(&format!("/api/v1/auth/users/{user}/sessions")).token(&admin);
        let ended = ended.send().await.unwrap();
        assert_eq!(ended.status_code(), StatusCode::OK, "{}", ended.text());

        let response = app
            .post("/api/v1/auth/me/identities/second/callback")
            .token(&access)
            .json(json!({"code": code, "state": query["state"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            (response.status_code(), response.json()["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{}",
            response.json()
        );
        let linked = crate::oidc::identity::for_user(&tenant, user).await.unwrap();
        assert!(linked.is_empty(), "không thêm liên kết: {linked:?}");
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá giữa lúc xác thực request và lúc ghi: không thêm liên kết, lỗi nói rõ tài khoản bị khoá.
#[tokio::test]
async fn tai_khoan_bi_khoa_giua_chung_thi_bao_bi_khoa() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        provider(&app, &admin, oidc_body(&fake, "second", false)).await;
        let tenant = services.tenant.clone();
        let login = json!({"email": "ada@example.com", "password": PASSWORD});
        let response = app.post("/api/v1/auth/login").json(login).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let access = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let user = uuid::Uuid::parse_str(me(&app, &access).await["id"].as_str().unwrap()).unwrap();
        let body = json!({"redirect_uri": REDIRECT, "current_password": PASSWORD});
        let request = app.post("/api/v1/auth/me/identities/second/start").token(&access);
        let response = request.json(body).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let url = response.json()["data"]["authorization_url"].as_str().unwrap().to_owned();
        let query: HashMap<String, String> = reqwest::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        let code = approve(&fake, &query, claims(&fake, "second", "z-1", "ada@example.com", true));

        test.freeze_reads(app.database()).await.unwrap();
        let disable = json!({"disabled": true});
        let ended = app.patch(&format!("/api/v1/auth/users/{user}")).token(&admin).json(disable);
        let ended = ended.send().await.unwrap();
        assert_eq!(ended.status_code(), StatusCode::OK, "{}", ended.text());

        let response = app
            .post("/api/v1/auth/me/identities/second/callback")
            .token(&access)
            .json(json!({"code": code, "state": query["state"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            (response.status_code(), response.json()["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.user_disabled")),
            "{}",
            response.json()
        );
        let linked = crate::oidc::identity::for_user(&tenant, user).await.unwrap();
        assert!(linked.is_empty(), "không thêm liên kết: {linked:?}");
    })
    .await
    .unwrap();
}

/// Người dùng cuối (realm `end_user`) tự liên kết nhà cung cấp của realm mình khi đã đăng nhập: được, như nhân sự.
#[tokio::test]
async fn nguoi_dung_cuoi_tu_lien_ket_duoc() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let mut body = oidc_body(&fake, "shop", false);
        body["realm"] = json!("end_user");
        provider(&app, &admin, body).await;
        let tenant = services.tenant.clone();
        let buyer = NewUser {
            email: "buyer@example.com".to_owned(),
            name: "Buyer".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let buyer = services.users.create_end_user(&tenant, Actor::system(), buyer).await.unwrap();
        let login =
            json!({"email": "buyer@example.com", "password": PASSWORD, "realm": "end_user"});
        let response = app.post("/api/v1/auth/login").json(login).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let access = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let body = json!({"redirect_uri": REDIRECT, "current_password": PASSWORD});
        let request = app.post("/api/v1/auth/me/identities/shop/start").token(&access);
        let response = request.json(body).send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let url = response.json()["data"]["authorization_url"].as_str().unwrap().to_owned();
        let query: HashMap<String, String> = reqwest::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        let code = approve(&fake, &query, claims(&fake, "shop", "b-1", "buyer@example.com", true));
        let response = app
            .post("/api/v1/auth/me/identities/shop/callback")
            .token(&access)
            .json(json!({"code": code, "state": query["state"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
        let linked = crate::oidc::identity::for_user(&tenant, buyer.id).await.unwrap();
        assert_eq!(linked.len(), 1);
    })
    .await
    .unwrap();
}

/// Đăng nhập bằng nhà cung cấp ngoài chỉ cấp khi liên kết còn lúc cấp: liên kết đã bị gỡ (đặt lại mật khẩu, khoá tài
/// khoản chen giữa) thì không mở phiên.
#[tokio::test]
async fn lien_ket_da_go_thi_khong_mo_phien() {
    TestDatabase::run(async |test| {
        let (_app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let provider = uuid::Uuid::now_v7();
        let refused =
            services.sessions.login_with_identity(&tenant, ada.id, provider, "gone", None).await;
        assert_eq!(refused.err().unwrap().code(), "auth.invalid_credentials");
    })
    .await
    .unwrap();
}
