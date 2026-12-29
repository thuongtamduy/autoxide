//! Đổi mật khẩu (mọi chế độ), khoá tài khoản và lấy lại tài khoản kết thúc quyền lâu dài đã cấp (client OAuth / MCP…). Cả
//! SQLite và Postgres.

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

/// Khoá rồi mở khoá tài khoản không làm grant OAuth sống lại.
#[tokio::test]
async fn khoa_roi_mo_khoa_khong_lam_grant_oauth_song_lai() {
    TestDatabase::run(async |test| {
        let (app, session) = oauth_app(test).await;
        let services = crate::testing::services(test).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        let (_, tokens) = exchange(&app, &client_id, &code, pkce_verifier()).await;
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        let (_, _, me) = call(&app, "GET", "/me", Some(&session), None).await;
        let id: uuid::Uuid = me["data"]["user"]["id"]
            .as_str()
            .or_else(|| me["data"]["id"].as_str())
            .unwrap_or_else(|| panic!("{me}"))
            .parse()
            .unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        // Người đang có là admin cuối cùng: thêm một admin khác để khoá được.
        let other = crate::user::NewUser {
            email: "second-admin@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: None,
        };
        services.users.create_with_roles(&services.tenant, actor, other, true).await.unwrap();
        for disabled in [true, false] {
            let changes =
                crate::user::UserChanges { disabled: Some(disabled), ..Default::default() };
            services.users.update(&services.tenant, actor, id, changes, None).await.unwrap();
        }
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client_id.as_str()),
        ];
        let (status, answer) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    })
    .await
    .unwrap();
}

/// Lấy lại tài khoản (`Recovery`) thu hồi quyền lâu dài, có event lý do `recovered`.
#[tokio::test]
async fn lay_lai_tai_khoan_thu_hoi_quyen_lau_dai() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let input = crate::user::NewUser {
            email: "it@example.com".to_owned(),
            name: "It".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let actor = autoxide_kernel::event::Actor::system();
        let it = services.users.create(tenant, actor, input).await.unwrap();
        services
            .users
            .write_password(
                tenant,
                autoxide_kernel::event::Actor::user(it.id),
                it.id,
                "password",
                "a brand new long password".to_owned(),
                crate::user::PasswordWrite::Recovery,
            )
            .await
            .unwrap();
        let rows: Vec<(String,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.access_revoked'")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let payload: Value = serde_json::from_str(&rows[0].0).unwrap();
        assert_eq!(payload["after"]["reason"], "recovered");
    })
    .await
    .unwrap();
}
