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
