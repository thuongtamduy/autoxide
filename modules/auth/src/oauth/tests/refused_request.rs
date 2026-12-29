//! Người dùng từ chối yêu cầu của client; quản trị liệt kê và thu hồi grant.

use super::*;

#[tokio::test]
async fn nguoi_dung_tu_choi_yeu_cau_va_quan_tri_liet_ke_thu_hoi_grant() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;

        // Từ chối một yêu cầu: trả đường chuyển hướng `error=access_denied`; dùng lại thì 404.
        let registration = json!({"redirect_uris": [REDIRECT], "client_name": "Test client"});
        let (_, _, client) = call(&app, "POST", "/oauth/register", None, Some(registration)).await;
        let client_id = client["client_id"].as_str().unwrap().to_owned();
        let authorize = format!(
            "/api/v1/auth/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={}\
             &code_challenge={}&code_challenge_method=S256&state=xyz&resource={}",
            encode(REDIRECT),
            pkce_challenge(),
            encode(&format!("{PUBLIC}/mcp")),
        );
        let answer = app.get(&authorize).send().await.unwrap();
        let token = query_of(answer.header("location"))["request"].clone();
        let deny = format!("/oauth/requests/{token}/deny");
        let (status, _, denied) = call(&app, "POST", &deny, Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{denied}");
        let redirect = denied["data"]["redirect_to"].as_str().unwrap();
        assert_eq!(query_of(redirect)["error"], "access_denied");
        let (status, _, _) = call(&app, "POST", &deny, Some(&session), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Quản trị (`auth.oauth_grants.manage`) thấy và thu hồi grant của người khác.
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let (status, _, grants) = call(&app, "GET", "/oauth-grants", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{grants}");
        let id = grants["data"][0]["id"].as_str().unwrap().to_owned();
        let (status, _, revoked) =
            call(&app, "DELETE", &format!("/oauth-grants/{id}"), Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert!(revoked["data"]["revoked_at"].is_string());
        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}
