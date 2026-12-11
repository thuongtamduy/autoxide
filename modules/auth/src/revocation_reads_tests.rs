//! Thu hồi có hiệu lực ngay dù bản đọc trễ: kiểm phiên, API key, token SCIM, tài khoản bị khoá đọc bản vừa commit,
//! không bản sao (`TestDatabase::freeze_reads` đóng băng `read()` như bản sao ngừng đồng bộ). Cả SQLite và Postgres.
//! Token OAuth: `oauth/tests/grant_revoke.rs`.

use autoxide_kernel::event::Actor;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::user::{NewUser, UserChanges};

/// Quản trị viên `boss`, header `Authorization` của nó.
async fn boss(app: &autoxide_testkit::TestApp, services: &crate::testing::Services) -> String {
    let input = NewUser {
        email: "boss@example.com".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&services.tenant, Actor::system(), input, true).await.unwrap();
    bearer(app, "boss@example.com", PASSWORD).await
}

async fn ada_id(services: &crate::testing::Services) -> Uuid {
    services.users.find_by_email(&services.tenant, "ada@example.com").await.unwrap().unwrap().id
}

/// Quản trị viên kết thúc mọi phiên của Ada: access token đã cấp bị từ chối ngay ở request kế tiếp.
#[tokio::test]
async fn ket_thuc_phien_roi_dung_ngay_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let admin = boss(&app, &services).await;
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;
        let id = ada_id(&services).await;
        let (status, _, _) = call(&app, "GET", "/me", Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK);

        test.freeze_reads(app.database()).await.unwrap();
        let path = format!("/users/{id}/sessions");
        let (status, _, ended) = call(&app, "DELETE", &path, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{ended}");

        let (status, _, refused) = call(&app, "GET", "/me", Some(&ada), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Khoá tài khoản: access token đã cấp bị từ chối ngay.
#[tokio::test]
async fn khoa_tai_khoan_roi_dung_ngay_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;
        let id = ada_id(&services).await;

        test.freeze_reads(app.database()).await.unwrap();
        let disable = UserChanges { disabled: Some(true), ..UserChanges::default() };
        services.users.update(&services.tenant, Actor::system(), id, disable, None).await.unwrap();

        let (status, _, refused) = call(&app, "GET", "/me", Some(&ada), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.user_disabled")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Thu hồi API key: key bị từ chối ngay ở request kế tiếp.
#[tokio::test]
async fn thu_hoi_api_key_roi_dung_ngay_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let admin = boss(&app, &services).await;
        let body = json!({"name": "script", "current_password": PASSWORD, "permissions": ["auth.users.read"]});
        let (status, _, created) = call(&app, "POST", "/api-keys", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let key = format!("Bearer {}", created["data"]["key"].as_str().unwrap());
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, _, _) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK);

        test.freeze_reads(app.database()).await.unwrap();
        let path = format!("/api-keys/{id}");
        let (status, _, revoked) = call(&app, "DELETE", &path, Some(&admin), None).await;
        assert!(status.is_success(), "{revoked}");

        let (status, _, refused) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    })
    .await
    .unwrap();
}

/// Thu hồi token SCIM: token bị từ chối ngay ở request kế tiếp.
#[tokio::test]
async fn thu_hoi_token_scim_roi_dung_ngay_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, _, admin, token) = crate::scim::tests::setup(test).await;
        let (status, _) = crate::scim::tests::scim(&app, "GET", "/Users", &token, None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, tokens) = call(&app, "GET", "/scim/tokens", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let id = tokens["data"][0]["id"].as_str().unwrap().to_owned();

        test.freeze_reads(app.database()).await.unwrap();
        let path = format!("/scim/tokens/{id}");
        let (status, _, revoked) = call(&app, "DELETE", &path, Some(&admin), None).await;
        assert!(status.is_success(), "{revoked}");

        let (status, refused) = crate::scim::tests::scim(&app, "GET", "/Users", &token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    })
    .await
    .unwrap();
}
