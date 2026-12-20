//! Event hỗ trợ tới khách qua outbox khách nền tảng (`support::relay`), qua REST với module `auth` thật, cả SQLite và
//! Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;

use crate::support_tests::{call, grant_body, set_mode, settle, setup_in};

/// Event hỗ trợ ghi ở outbox khách nền tảng cùng transaction với việc chính (không mất khi ghi sang khách lỗi); bộ
/// chuyển đưa sang khách khi dispatcher chạy, mỗi việc một event, giao lại cũng không chuyển tiếp từ khách.
#[tokio::test]
async fn event_ho_tro_qua_outbox_nen_tang_roi_toi_khach() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        set_mode(&setup, "standing").await;
        let body = grant_body(&setup, "support", 2);
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = granted["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = call(&setup, "GET", "/me", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK);
        let path = format!("/support-grants/{id}?tenant_id={}", setup.shop.id().as_uuid());
        let (status, _) = call(&setup, "DELETE", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK);

        // Chưa chạy dispatcher: cả ba việc đã nằm ở outbox khách nền tảng, khách chưa có.
        let names = |tenant: &autoxide_kernel::tenancy::TenantContext| {
            let tenant = tenant.clone();
            async move {
                tenant
                    .db()
                    .read()
                    .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant AND name LIKE 'auth.support_access_%'")
                    .all::<(String,)>()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|(name,)| name)
                    .filter(|name| name != "auth.support_access_mode_changed")
                    .collect::<Vec<_>>()
            }
        };
        let platform = setup.app.tenant_directory(&crate::testing::manifest())
            .platform_tenant(&crate::cross_tenant::PLATFORM)
            .unwrap();
        let mut held = names(&platform).await;
        held.sort();
        assert_eq!(
            held,
            ["auth.support_access_granted", "auth.support_access_revoked", "auth.support_access_started"]
        );
        assert_eq!(names(&setup.shop).await, Vec::<String>::new());

        // Dispatcher chạy (hai lượt): khách nhận đúng mỗi việc một event.
        settle(&setup.app).await;
        settle(&setup.app).await;
        let mut relayed = names(&setup.shop).await;
        relayed.sort();
        assert_eq!(relayed, held);
        assert_eq!(names(&platform).await.len(), 3, "the copies at the tenant are not relayed back");
    })
    .await
    .unwrap();
}
