//! Đổi token cho agent (RFC 8693) qua REST và MCP: token con hẹp quyền, chết theo grant cha, đua với thu hồi. Cả
//! SQLite và Postgres.

use super::*;

/// Đổi token cho agent (RFC 8693): token con hẹp quyền, sống ngắn, không refresh, không
/// đổi tiếp; xin quyền ngoài grant cha bị từ chối; thu hồi grant cha thì token con chết theo.
#[tokio::test]
async fn doi_token_cho_agent_hep_quyen_va_chet_theo_grant_cha() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.read", "notes.write"]).await;
        let (status, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let parent = tokens["access_token"].as_str().unwrap().to_owned();
        let exchange_with = |scope: &'static str, subject: String, client: String| {
            let app = &app;
            async move {
                form(
                    app,
                    "/oauth/token",
                    &[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
                        ("subject_token", subject.as_str()),
                        ("subject_token_type", "urn:ietf:params:oauth:token-type:access_token"),
                        ("scope", scope),
                        ("client_id", client.as_str()),
                        ("actor_name", "Researcher"),
                    ],
                )
                .await
            }
        };
        let metadata =
            app.get("/.well-known/oauth-authorization-server").send().await.unwrap().json();
        assert!(
            metadata["grant_types_supported"]
                .as_array()
                .unwrap()
                .contains(&json!("urn:ietf:params:oauth:grant-type:token-exchange"))
        );

        // Quyền ngoài grant cha, client khác, scope rỗng: từ chối.
        let (status, error) =
            exchange_with("notes.delete", parent.clone(), client_id.clone()).await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_scope"))
        );
        let (status, error) = exchange_with("notes.read", parent.clone(), "other".to_owned()).await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant"))
        );
        let (status, error) = form(
            &app,
            "/oauth/token",
            &[
                ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
                ("subject_token", parent.as_str()),
                ("subject_token_type", "urn:ietf:params:oauth:token-type:access_token"),
                ("scope", "notes.read"),
                ("client_id", client_id.as_str()),
                ("audience", "https://api.example.test/api/v1"),
            ],
        )
        .await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_target"))
        );
        let (status, error) = exchange_with(" ", parent.clone(), client_id.clone()).await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_scope"))
        );

        let (status, child) = exchange_with("notes.read", parent.clone(), client_id.clone()).await;
        assert_eq!(status, StatusCode::OK, "{child}");
        assert_eq!(child["scope"], "notes.read");
        assert_eq!(child["issued_token_type"], "urn:ietf:params:oauth:token-type:access_token");
        assert!(child.get("refresh_token").is_none(), "{child}");
        assert!(child["expires_in"].as_i64().unwrap() > 0);
        let child_token = child["access_token"].as_str().unwrap().to_owned();
        assert_eq!(mcp_status(&app, &child_token).await, StatusCode::OK);
        // Token con không đổi tiếp được.
        let (status, error) =
            exchange_with("notes.read", child_token.clone(), client_id.clone()).await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_request"))
        );

        // Người dùng thấy grant con với tên agent và grant cha của nó.
        let (_, _, grants) = call(&app, "GET", "/me/oauth-grants", Some(&session), None).await;
        let list = grants["data"].as_array().unwrap();
        let parent_view = list.iter().find(|grant| grant["parent_grant_id"].is_null()).unwrap();
        let child_view = list.iter().find(|grant| !grant["parent_grant_id"].is_null()).unwrap();
        assert_eq!(child_view["parent_grant_id"], parent_view["id"]);
        assert_eq!(child_view["actor_name"], "Researcher");
        assert_eq!(child_view["permissions"], json!(["notes.read"]));

        // Thu hồi grant cha: token con chết theo.
        let parent_id = parent_view["id"].as_str().unwrap();
        let (status, _, _) =
            call(&app, "DELETE", &format!("/me/oauth-grants/{parent_id}"), Some(&session), None)
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mcp_status(&app, &child_token).await, StatusCode::UNAUTHORIZED);
        let (_, _, grants) = call(&app, "GET", "/me/oauth-grants", Some(&session), None).await;
        assert!(
            grants["data"].as_array().unwrap().iter().all(|grant| !grant["revoked_at"].is_null())
        );
    })
    .await
    .unwrap();
}

/// Gửi lệnh đổi token của `client_id` cho `subject`, xin `scope`.
async fn token_exchange(
    app: &TestApp,
    client_id: &str,
    subject: &str,
    scope: &str,
) -> (StatusCode, Value) {
    form(
        app,
        "/oauth/token",
        &[
            ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
            ("subject_token", subject),
            ("subject_token_type", "urn:ietf:params:oauth:token-type:access_token"),
            ("scope", scope),
            ("client_id", client_id),
        ],
    )
    .await
}

/// Đổi token đua với thu hồi grant cha, cả SQLite và Postgres: lượt đổi nào thắng
/// cũng không để lại grant con sống của một grant cha đã thu hồi, và token con đã trả không dùng được.
#[tokio::test]
async fn doi_token_dong_thoi_voi_thu_hoi_khong_de_lai_token_con_song() {
    TestDatabase::run(async |test| {
        let (app, session, tenant) = oauth_setup(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let parent = tokens["access_token"].as_str().unwrap().to_owned();
        let (_, _, grants) = call(&app, "GET", "/me/oauth-grants", Some(&session), None).await;
        let parent_id = grants["data"][0]["id"].as_str().unwrap().to_owned();
        let revoke = format!("/me/oauth-grants/{parent_id}");
        let (first, second, third, revoked) = tokio::join!(
            token_exchange(&app, &client_id, &parent, "notes.write"),
            token_exchange(&app, &client_id, &parent, "notes.write"),
            token_exchange(&app, &client_id, &parent, "notes.write"),
            call(&app, "DELETE", &revoke, Some(&session), None),
        );
        assert_eq!(revoked.0, StatusCode::OK);
        for (status, answer) in [first, second, third] {
            if status == StatusCode::OK {
                let child = answer["access_token"].as_str().unwrap();
                assert_eq!(mcp_status(&app, child).await, StatusCode::UNAUTHORIZED);
            } else {
                assert_eq!(answer["error"], "invalid_grant", "{answer}");
            }
        }
        let live = tenant
            .db()
            .read()
            .find::<GrantRow>()
            .filter(GrantRow::REVOKED_AT.is_null())
            .all()
            .await
            .unwrap();
        assert!(live.is_empty(), "{live:?}");
        assert_eq!(stored(&tenant).await.0, 0, "không còn token nào lưu lại");
    })
    .await
    .unwrap();
}

/// Chỉ access token gốc còn sống đổi được: refresh token thì không; thu hồi riêng một token con không đụng tới grant
/// cha; `/oauth/revoke` với token con chỉ thu hồi token con.
#[tokio::test]
async fn doi_token_chi_tu_access_token_va_thu_hoi_rieng_token_con() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let parent = tokens["access_token"].as_str().unwrap().to_owned();
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        let (status, error) = token_exchange(&app, &client_id, &refresh, "notes.write").await;
        assert_eq!(
            (status, error["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant"))
        );

        let (_, first) = token_exchange(&app, &client_id, &parent, "notes.write").await;
        let first = first["access_token"].as_str().unwrap().to_owned();
        let (_, second) = token_exchange(&app, &client_id, &parent, "notes.write").await;
        let second = second["access_token"].as_str().unwrap().to_owned();
        let (status, _) = form(
            &app,
            "/oauth/revoke",
            &[("token", first.as_str()), ("client_id", client_id.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mcp_status(&app, &first).await, StatusCode::UNAUTHORIZED);
        assert_eq!(mcp_status(&app, &second).await, StatusCode::OK);
        assert_eq!(mcp_status(&app, &parent).await, StatusCode::OK);

        let (_, _, grants) = call(&app, "GET", "/me/oauth-grants", Some(&session), None).await;
        let child = grants["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|grant| !grant["parent_grant_id"].is_null() && grant["revoked_at"].is_null())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, _, _) =
            call(&app, "DELETE", &format!("/me/oauth-grants/{child}"), Some(&session), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mcp_status(&app, &second).await, StatusCode::UNAUTHORIZED);
        assert_eq!(mcp_status(&app, &parent).await, StatusCode::OK);
    })
    .await
    .unwrap();
}
