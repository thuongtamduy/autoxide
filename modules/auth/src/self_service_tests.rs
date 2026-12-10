//! Việc ghi tự phục vụ trên tài khoản của chính mình (đổi hồ sơ, huỷ đổi email, gửi lại mail xác minh, kết thúc lần
//! kích hoạt role) chỉ làm bằng phiên đăng nhập: API key hay token cấp cho app — kể cả quyền hẹp — bị 403
//! `auth.session_required`. Cả SQLite và Postgres.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use autoxide_kernel::event::Actor;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::user::NewUser;

#[tokio::test]
async fn api_key_hep_khong_ghi_duoc_tai_khoan_cua_chu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services
            .users
            .create_with_roles(&services.tenant, Actor::system(), boss, true)
            .await
            .unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let body =
            json!({"name": "script", "current_password": PASSWORD, "permissions": ["notes.read"]});
        let (status, _, created) =
            call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let key = format!("Bearer {}", created["data"]["key"].as_str().unwrap());

        let activation = format!("/me/role-activations/{}", uuid::Uuid::now_v7());
        for (method, path, body) in [
            ("PATCH", "/me", Some(json!({"name": "Changed"}))),
            ("DELETE", "/me/email", None),
            ("POST", "/me/email/verification", None),
            ("DELETE", activation.as_str(), None),
        ] {
            let (status, _, refused) = call(&app, method, path, Some(&key), body).await;
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("auth.session_required")),
                "{method} {path}: {refused}"
            );
        }
        let (_, _, me) = call(&app, "GET", "/me", Some(&session), None).await;
        assert_eq!(me["data"]["name"], "Boss");
        // Phiên đăng nhập vẫn làm được.
        let body = json!({"name": "Changed"});
        let (status, _, changed) = call(&app, "PATCH", "/me", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
    })
    .await
    .unwrap();
}
