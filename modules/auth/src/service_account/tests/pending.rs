//! Người tạo là tài khoản tự đăng ký chưa xác minh email: không xoay được key, không tạo được key cho tài khoản dịch vụ
//! (`create_replacing`). Cả SQLite và Postgres.

use super::*;

async fn mark_pending(services: &Services, user: Uuid) {
    let transaction = services.tenant.db().begin_write().await.unwrap();
    crate::pending_registration::mark_pending_in(&transaction, &services.tenant, user)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn chua_xac_minh_email_thi_khong_xoay_va_khong_tao_key_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let boss_id = root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let body = json!({"name": "nightly", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, made) = call(&app, "POST", "/api-keys", Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let key_id = made["data"]["id"].as_str().unwrap().to_owned();
        let id = create(&app, &boss, "sync").await;
        let worker = role(&services, "worker", &["auth.users.read"], false).await;
        let (status, answer) = give(&app, &services, &boss, &id, &[worker]).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        mark_pending(&services, boss_id).await;

        let confirm = json!({"current_password": PASSWORD});
        let rotate = format!("/api-keys/{key_id}/rotate");
        let (status, _, refused) = call(&app, "POST", &rotate, Some(&boss), Some(confirm)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.email_verification_required")),
            "{refused}"
        );
        let keys = format!("/service-accounts/{id}/api-keys");
        let body = json!({"name": "prod", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, refused) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.email_verification_required")),
            "{refused}"
        );
        assert_eq!(crate::testing::count_rows(&services.database, "auth_api_key").await, 1, "chỉ còn key ban đầu");
    })
    .await
    .unwrap();
}
