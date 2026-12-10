//! Số câu SQL của `GET /auth/me` gọi bằng API key: key cùng permission của nó đọc trong một câu (LEFT JOIN), nên chỉ
//! hơn access token đúng một câu (đọc key); quyền của key vẫn đủ mọi permission của nó. Chạy trên SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::user::NewUser;

#[tokio::test]
async fn me_bang_api_key_bon_cau_sql() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let body = json!({
            "name": "agent", "current_password": PASSWORD,
            "permissions": ["auth.users.read", "auth.roles.read", "notes.read"],
        });
        let (status, _, created) =
            call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let key = format!("Bearer {}", created["data"]["key"].as_str().unwrap());
        // Lần đầu ghi `last_used_at` (tối đa một lần mỗi phút): đo lần sau.
        let (status, _, me) = call(&app, "GET", "/me", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");

        let ((status, _, me), statements) =
            app.statements(call(&app, "GET", "/me", Some(&key), None)).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        let mut permissions: Vec<&str> = me["data"]["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        permissions.sort_unstable();
        assert_eq!(permissions, ["auth.roles.read", "auth.users.read", "notes.read"], "{me}");
        assert_eq!(me["data"]["all_permissions"], false, "{me}");
        // Đọc key + permission của key, quyền của chủ key, tài khoản, email đang chờ đổi. Trước: 5 câu.
        assert_eq!(statements.len(), 4, "{statements:#?}");
        assert!(
            !statements
                .iter()
                .any(|sql| sql.starts_with("SELECT")
                    && sql.contains("FROM \"auth_api_key_permission\"")),
            "the key's permissions are read in the key's query: {statements:#?}"
        );

        // Access token: một câu ít hơn (không có câu đọc key).
        let (_, token_statements) =
            app.statements(call(&app, "GET", "/me", Some(&session), None)).await;
        assert_eq!(token_statements.len(), 3, "{token_statements:#?}");
    })
    .await
    .unwrap();
}
