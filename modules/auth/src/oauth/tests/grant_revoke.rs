//! Thu hồi grant OAuth của người khác: người thu hồi phải bao trùm quyền của chủ grant. Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn nguoi_quan_ly_grant_khong_thu_hoi_duoc_grant_cua_nguoi_quyen_cao_hon() {
    TestDatabase::run(async |test| {
        let (app, session, tenant) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let access = tokens["access_token"].as_str().unwrap().to_owned();
        let (status, _, grants) = call(&app, "GET", "/oauth-grants", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{grants}");
        let grant = grants["data"][0]["id"].as_str().unwrap().to_owned();

        // `helper` chỉ có `auth.oauth_grants.manage`.
        let body = json!({"name": "grants", "permissions": ["auth.oauth_grants.manage"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let services = crate::testing::services(test).await;
        let helper = NewUser {
            email: "helper@example.com".to_owned(),
            name: "Helper".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let helper = services.users.create(&tenant, Actor::system(), helper).await.unwrap();
        let body = json!({"role_ids": [role["data"]["id"]]});
        let path = format!("/users/{}/roles", helper.id);
        let (status, _, saved) = call(&app, "PUT", &path, Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let helper = bearer(&app, "helper@example.com", PASSWORD).await;

        let path = format!("/oauth-grants/{grant}");
        let (status, _, refused) = call(&app, "DELETE", &path, Some(&helper), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions")),
            "{refused}"
        );
        assert_eq!(mcp_status(&app, &access).await, StatusCode::OK);
        // Chủ grant (quản trị viên toàn quyền) vẫn thu hồi được.
        let (status, _, revoked) = call(&app, "DELETE", &path, Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}
