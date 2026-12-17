//! `auth.sso_only`: khách chỉ cho nhân sự đăng nhập qua nhà cung cấp danh tính. Mật khẩu (đúng), link email, đặt lại
//! mật khẩu bị chặn (403 `auth.sso_required`; không thư nào được gửi), tài khoản khẩn cấp vẫn vào được; email lạ và
//! mật khẩu sai trả lỗi như cũ (không lộ gì); người dùng cuối không bị ảnh hưởng. SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_organizations::api::OrgDirectory;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::http::test_support::{PASSWORD, app_built, call_with};
use crate::registration_tests::OrgValues;
use crate::user::NewUser;

const HOME: [(&str, &str); 1] = [("autoxide-tenant", "default")];

/// Chạy các job đang chờ bằng worker của chính app (dịch vụ của app đọc chính sách của khách).
async fn run_jobs(app: &autoxide_testkit::TestApp) {
    let worker = app.modules().worker(2).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn chi_sso_chan_mat_khau_va_thu_tru_tai_khoan_khan_cap() {
    TestDatabase::run(async |test| {
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let (app, services) =
            app_built(test, false, |builder| builder.provide::<dyn OrgDirectory>(provided)).await;
        let tenant = &services.tenant;
        let glass = NewUser {
            email: "glass@example.com".to_owned(),
            name: "Break glass".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let glass = services.users.create(tenant, Actor::system(), glass).await.unwrap().id;
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(crate::role::emergency::EmergencyRow {
                id: uuid::Uuid::now_v7(),
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                user_id: glass,
                created_by: None,
                created_at: autoxide_kernel::time::Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        orgs.set(tenant.id(), "auth.sso_only", json!(true));
        let login = async |email: &str, password: &str| {
            let body = json!({"email": email, "password": password});
            let (status, _, answer) = call_with(&app, "POST", "/login", &HOME, Some(body)).await;
            (status, answer["code"].as_str().unwrap_or_default().to_owned())
        };

        // Mật khẩu đúng của nhân sự: không mở phiên.
        assert_eq!(
            login("ada@example.com", PASSWORD).await,
            (StatusCode::FORBIDDEN, "auth.sso_required".to_owned())
        );
        // Mật khẩu sai / email lạ: như cũ — không lộ ai có tài khoản, ai là tài khoản khẩn cấp.
        let invalid = (StatusCode::UNAUTHORIZED, "auth.invalid_credentials".to_owned());
        assert_eq!(login("ada@example.com", "not the right password").await, invalid);
        assert_eq!(login("ghost@example.com", PASSWORD).await, invalid);
        assert_eq!(login("glass@example.com", "not the right password").await, invalid);
        // Tài khoản khẩn cấp: vẫn vào bằng mật khẩu.
        assert_eq!(login("glass@example.com", PASSWORD).await.0, StatusCode::OK);

        // Đặt lại mật khẩu: không thư cho nhân sự thường, thư vẫn tới tài khoản khẩn cấp.
        services.mails.clear();
        for email in ["ada@example.com", "glass@example.com"] {
            let body = json!({"email": email});
            let (status, _, _) =
                call_with(&app, "POST", "/password-reset", &HOME, Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED);
        }
        run_jobs(&app).await;
        assert!(services.mails.to("ada@example.com").is_empty());
        assert_eq!(services.mails.to("glass@example.com").len(), 1);

        // Token đặt lại phát TRƯỚC khi bật chính sách: không đặt được mật khẩu.
        orgs.set(tenant.id(), "auth.sso_only", json!(false));
        services.mails.clear();
        let body = json!({"email": "ada@example.com"});
        call_with(&app, "POST", "/password-reset", &HOME, Some(body)).await;
        run_jobs(&app).await;
        let token = crate::testing::last_token(&services);
        orgs.set(tenant.id(), "auth.sso_only", json!(true));
        let body = json!({"token": token, "password": "a long and unusual passphrase"});
        let (status, _, refused) =
            call_with(&app, "POST", "/password-reset/confirm", &HOME, Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.sso_required"))
        );

        // Tắt chính sách: mật khẩu dùng lại được.
        orgs.set(tenant.id(), "auth.sso_only", json!(false));
        assert_eq!(login("ada@example.com", PASSWORD).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}
