//! Đổi mật khẩu (mọi chế độ) kết thúc cả quyền đã cấp cho client OAuth / MCP. Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn doi_mat_khau_mac_dinh_thu_hoi_grant_oauth() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        assert_eq!(mcp_status(&app, &access).await, StatusCode::OK);

        let body =
            json!({"current_password": PASSWORD, "new_password": "a brand new passphrase 42"});
        let (status, _, changed) =
            call(&app, "POST", "/me/password", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{changed}");

        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client_id.as_str()),
        ];
        let (status, answer) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"], "invalid_grant");
    })
    .await
    .unwrap();
}
