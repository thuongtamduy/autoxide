//! Gắn lượt đăng nhập OIDC với trình duyệt đã mở nó (`browser_secret`). Cả SQLite và Postgres.

use super::*;

/// Lượt gắn trình duyệt (`bind_browser`, mặc định bật — không gửi trường này cũng gắn): `code` + `state` không kèm
/// `browser_secret` đúng thì không kết thúc được; kèm đúng thì đăng nhập như thường. Chỉ `false` rõ ràng mới tắt.
#[tokio::test]
async fn luot_gan_trinh_duyet_doi_browser_secret() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        provider(&app, &admin, oidc_body(&fake, "idp", false)).await;
        // Ada (không role) đã xác minh email: đăng nhập lần đầu tự liên kết.
        let tenant = services.tenant.clone();
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, ada.id, &ada.email, Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let bound = async || {
            let body = json!({"redirect_uri": REDIRECT});
            let response = app.post("/api/v1/auth/oidc/idp/start").json(body).send().await.unwrap();
            assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
            let data = response.json()["data"].clone();
            let url = reqwest::Url::parse(data["authorization_url"].as_str().unwrap()).unwrap();
            let query: HashMap<String, String> =
                url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
            (query, data["browser_secret"].as_str().unwrap().to_owned())
        };
        let finish = async |code: &str, state: &str, secret: Option<&str>| {
            let mut body = json!({"code": code, "state": state});
            if let Some(secret) = secret {
                body["browser_secret"] = json!(secret);
            }
            let response =
                app.post("/api/v1/auth/oidc/idp/callback").json(body).send().await.unwrap();
            (response.status_code(), response.json())
        };
        for wrong in [None, Some("not-the-secret")] {
            let (query, _) = bound().await;
            let code = approve(&fake, &query, claims(&fake, "idp", "s-1", "ada@example.com", true));
            let (status, body) = finish(&code, &query["state"], wrong).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["code"], "auth.oidc_state_invalid");
        }
        let (query, secret) = bound().await;
        let code = approve(&fake, &query, claims(&fake, "idp", "s-1", "ada@example.com", true));
        let (status, body) = finish(&code, &query["state"], Some(&secret)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Tắt rõ ràng: không có `browser_secret`, `code` + `state` đủ để kết thúc.
        let response = app
            .post("/api/v1/auth/oidc/idp/start")
            .json(json!({"redirect_uri": REDIRECT, "bind_browser": false}))
            .send()
            .await
            .unwrap();
        assert!(response.json()["data"].get("browser_secret").is_none());
        let query = started(&response.json());
        let code = approve(&fake, &query, claims(&fake, "idp", "s-1", "ada@example.com", true));
        let (status, body) = finish(&code, &query["state"], None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
