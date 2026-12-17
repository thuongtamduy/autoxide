//! Dựng app có OAuth bật cho các test OAuth (cả SQLite và Postgres).

use super::*;

pub(super) async fn oauth_app(test: &TestDatabase) -> (TestApp, String) {
    let (app, session, _) = oauth_setup(test).await;
    (app, session)
}

/// Như [`oauth_app`], kèm khách của app để test đọc thẳng bảng của module.
pub(super) async fn oauth_setup(test: &TestDatabase) -> (TestApp, String, TenantContext) {
    oauth_setup_with(test, |builder| builder).await
}

/// Như [`oauth_setup`], `extra` thêm vào bộ dựng (vd khách thứ hai).
pub(super) async fn oauth_setup_with(
    test: &TestDatabase,
    extra: impl FnOnce(autoxide_testkit::TestAppBuilder<'_>) -> autoxide_testkit::TestAppBuilder<'_>,
) -> (TestApp, String, TenantContext) {
    let (app, session, services) = oauth_services(test, extra).await;
    (app, session, services.tenant)
}

/// Như [`oauth_setup_with`], trả cả `Services` (vd để đọc thư đã gửi).
pub(super) async fn oauth_services(
    test: &TestDatabase,
    extra: impl FnOnce(autoxide_testkit::TestAppBuilder<'_>) -> autoxide_testkit::TestAppBuilder<'_>,
) -> (TestApp, String, crate::testing::Services) {
    let (app, services) = app_built(test, false, |builder| {
        extra(builder)
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", PUBLIC)
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting("AUTOXIDE_AUTH_OAUTH_CONSENT_URL", CONSENT)
            // Máy chủ tài liệu metadata của client trong test chạy ở 127.0.0.1.
            .setting("AUTOXIDE_AUTH_OAUTH_ALLOW_PRIVATE_NETWORKS", "true")
            // Mặc định tắt; các bài ở đây dùng cả đăng ký động. Bài "mặc định tắt" tự dựng app không đặt biến này.
            .setting("AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION", "true")
    })
    .await;
    let boss = NewUser {
        email: "boss@example.com".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&services.tenant, Actor::system(), boss, true).await.unwrap();
    let session = bearer_home(&app, "boss@example.com", PASSWORD).await;
    (app, session, services)
}
