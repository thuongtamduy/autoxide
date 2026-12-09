//! Nhắc thanh toán: giành mốc trước khi gửi, trả mốc khi gửi lỗi, không nhắc kỳ đã trả.

use super::*;
use crate::entity::billing_period;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::unstable::mail::Mail;

/// Mailer giả gửi lỗi khi `failing` bật (máy chủ mail / hàng đợi hỏng), còn lại chuyển cho `inner`.
#[derive(Default)]
struct Flaky {
    inner: Outbox,
    failing: std::sync::atomic::AtomicBool,
    refused: std::sync::atomic::AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl Mailer for Flaky {
    async fn send(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        mail: Mail,
    ) -> Result<(), autoxide_kernel::error::Error> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            self.refused.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Err(autoxide_kernel::error::Error::internal("the mail queue is down"));
        }
        self.inner.send(tenant, mail).await
    }
}

/// Kỳ đầu tiên (của `acme`), đọc bản mới nhất.
async fn first_period(app: &TestApp) -> billing_period::Model {
    let every = autoxide_testkit::all_tenants(app.registry().control());
    every.read_latest().find::<billing_period::Model>().one().await.unwrap().unwrap()
}

/// Gửi lỗi thì mốc được trả lại: lượt sau gửi được, đúng một mail.
#[tokio::test]
async fn gui_loi_tra_moc_luot_sau_gui_duoc() {
    TestDatabase::run(async |test| {
        let mailer = Arc::new(Flaky::default());
        let shared: Arc<dyn Mailer> = mailer.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
            .provide::<dyn Mailer>(shared)
            .module(crate::module())
            .tenant("acme")
            .user("ops", 1, &OPS)
            .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
            .build()
            .await
            .unwrap();
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        let body =
            json!({"plan_id": pro.0, "price_id": pro.1, "billing_email": "billing@acme.example"});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        let soon = Timestamp::now() + Duration::from_hours(12);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()),
        )
        .await;
        mailer.failing.store(true, std::sync::atomic::Ordering::SeqCst);
        tick(&app).await;
        tick(&app).await;
        assert!(mailer.refused.load(std::sync::atomic::Ordering::SeqCst) >= 1, "a send was tried");
        assert!(mailer.inner.sent().is_empty());
        let every = autoxide_testkit::all_tenants(app.registry().control());
        let open = every
            .read_latest()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::KIND.eq("renewal".to_owned()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(open.reminders, "[]", "the reminder is given back");
        mailer.failing.store(false, std::sync::atomic::Ordering::SeqCst);
        tick(&app).await;
        tick(&app).await;
        assert_eq!(mailer.inner.sent().len(), 1, "{:?}", mailer.inner.sent());
    })
    .await
    .unwrap();
}

/// Kỳ đã trả sau khi lượt nhắc đọc danh sách: lượt đó không giành được mốc (không gửi), mốc không ghi.
#[tokio::test]
async fn ky_da_tra_khong_gianh_duoc_moc_nhac() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign_unpaid(&app, &pro, false).await;
        let period = first_period(&app).await;
        assert_eq!(period.status, "open");
        sql(&app, "UPDATE plans_billing_period SET status = 'paid'").await;
        let every = autoxide_testkit::all_tenants(app.registry().control());
        let claim = crate::lifecycle::reminders::claim_reminder;
        assert!(claim(&every, &period, "overdue").await.unwrap().is_none());
        assert_eq!(first_period(&app).await.reminders, "[]");
    })
    .await
    .unwrap();
}
