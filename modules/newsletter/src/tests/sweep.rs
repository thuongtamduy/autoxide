//! Job dọn theo hạn `newsletter.cleanup` (một job mỗi database) qua `JobContext` với lý do xuyên khách đã khai, cả
//! SQLite và Postgres: dọn ở MỌI khách trên database, mỗi khách ở đúng khách của nó; module bật và phần nghỉ như nhau.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::unstable::mail::Mailer;
use autoxide_testkit::{TestApp, TestDatabase};

use super::{list, subscribe};
use crate::testing::{config, service_in};

/// Lùi ngày xin đăng ký của mọi đăng ký (mọi khách) 40 ngày: quá hạn chờ xác nhận 30 ngày.
async fn age_requests(database: &autoxide_kernel::database::Database) {
    let old = Timestamp::now() - Duration::from_hours(24 * 40);
    let all = autoxide_testkit::all_tenants(database);
    let write = all.begin_write().await.unwrap();
    write
        .update::<crate::entity::SubscriptionRow>()
        .set(crate::entity::SubscriptionRow::REQUESTED_AT, old)
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Job dọn theo hạn (một job mỗi database) chạy qua `JobContext` với lý do `newsletter.cleanup` mà module khai: xoá
/// đăng ký chưa xác nhận quá hạn của MỌI khách trên database, mỗi khách ở đúng khách của nó; phần nghỉ cũng vậy.
#[tokio::test]
async fn job_don_quet_moi_khach_bang_ly_do_da_khai() {
    use autoxide_kernel::job::{JobContext, JobHandler};
    TestDatabase::run(async |test| {
        let mailer: Arc<dyn Mailer> = Arc::new(crate::testing::FakeMailer::default());
        let app = TestApp::builder(test)
            .tenant("other")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenants = || app.tenant_directory(&crate::testing::manifest());
        let h = service_in(test, config(), tenants()).await;
        let o = crate::testing::Harness { tenant: app.tenant("other").await.unwrap(), ..h.clone() };
        let job = || {
            JobContext::for_database(
                app.database().clone(),
                crate::retention::CLEANUP,
                serde_json::Value::Null,
                1,
            )
            .declared_by(&crate::testing::manifest())
        };
        list(&h, "weekly", true).await;
        list(&o, "weekly", true).await;

        for (round, ip) in [(0, "203.0.113.80"), (1, "203.0.113.81")] {
            let email = format!("ada{round}@example.com");
            subscribe(&h, &email, &["weekly"], ip).await.unwrap();
            subscribe(&o, &email, &["weekly"], ip).await.unwrap();
            assert_eq!(super::subscriptions(&h.database).await.len(), 2);
            age_requests(&h.database).await;
            if round == 0 {
                crate::retention::Cleanup { service: h.service.clone() }.run(&job()).await.unwrap();
            } else {
                let dormant = crate::retention::DormantCleanup {
                    config: config(),
                    tenants: tenants(),
                    guard: None,
                };
                dormant.run(&job()).await.unwrap();
            }
            // Đăng ký chờ xác nhận của cả hai khách đã bị xoá.
            assert!(super::subscriptions(&h.database).await.is_empty(), "round {round}");
        }
    })
    .await
    .unwrap();
}
