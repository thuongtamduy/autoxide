//! `Cache-Control: no-store` chỉ ở route trả secret: route khác (tạo role) để lớp idempotency giữ kết quả, gửi lại
//! cùng `Idempotency-Key` nhận câu trả lời cũ; route trả secret một lần (API key, đăng nhập) thì không, kể cả lỗi.
//! Cả SQLite và Postgres.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call_with};

#[tokio::test]
async fn chi_route_tra_secret_mang_no_store() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;

        // Lớp idempotency (module `idempotency`, không có trong app test này) giữ kết quả khi response không mang
        // `no-store` và trả 409 `idempotency_result_not_kept` khi có; kernel kiểm hành vi đó. Ở đây: đúng route mang
        // đúng header.
        let headers = [("authorization", admin.as_str())];
        let body = json!({"name": "editor", "permissions": ["auth.users.read"]});
        let (status, plain, created) = call_with(&app, "POST", "/roles", &headers, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(!plain["cache-control"].contains("no-store"), "{created}");

        let body = json!({"name": "script", "current_password": PASSWORD, "permissions": ["auth.users.read"]});
        let (status, secret, made) = call_with(&app, "POST", "/api-keys", &headers, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(&secret["cache-control"], "no-store");
        let body = json!({"email": "root@example.com", "password": "wrong password here"});
        let (status, secret, _) = call_with(&app, "POST", "/login", &[], Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(&secret["cache-control"], "no-store", "lỗi của route trả token cũng no-store");
    })
    .await
    .unwrap();
}
