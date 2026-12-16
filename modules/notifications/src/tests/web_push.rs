//! Web push tới nhiều trình duyệt của một người, cả SQLite và Postgres: mỗi trình duyệt nhận một tin đúng một lần;
//! một trình duyệt lỗi không làm hỏng các trình duyệt còn lại, chạy lại job không gửi trùng; dịch vụ đẩy báo mất
//! (404 / 410) thì gỡ đăng ký đó.

use super::*;

async fn subscribe(fx: &Fixture, endpoint: &str) -> String {
    let body =
        json!({"endpoint": endpoint, "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
    let (status, created) =
        call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Số job `notifications.deliver` đang chờ chạy (chưa xong, chưa vào dead-letter).
async fn pending_deliveries(fx: &Fixture) -> usize {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    // Cột `kind` lấy hai lần chỉ để đọc thành tuple; cần số dòng.
    let rows: Vec<(String, String)> = all_tenants(fx.app.database())
        .read()
        .sql("SELECT kind, kind AS again FROM notifications_jobs WHERE kind = 'notifications.deliver' AND completed_at IS NULL AND failed_at IS NULL")
        .all()
        .await
        .unwrap();
    rows.len()
}

/// Cho mọi job `notifications.deliver` đã xong chạy lại thật (như worker chạy trùng / job bị xếp lại).
async fn rerun_deliveries(fx: &Fixture) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
    transaction
        .sql("UPDATE notifications_jobs SET completed_at = NULL, claimed_by = NULL, claimed_until = NULL, run_at = :now WHERE kind = 'notifications.deliver'")
        .bind("now", Timestamp::now())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Endpoint của các đăng ký còn lại.
async fn endpoints(fx: &Fixture) -> Vec<String> {
    all_tenants(fx.app.database())
        .read()
        .find::<crate::entity::PushSubscription>()
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.endpoint)
        .collect()
}

/// Số lần endpoint `endpoint` đã nhận tin (mọi tin).
fn received(fx: &Fixture, endpoint: &str) -> usize {
    fx.web_push.sent.lock().unwrap().iter().filter(|(to, _)| to == endpoint).count()
}

#[tokio::test]
async fn mot_trinh_duyet_loi_khong_lam_hong_cac_trinh_duyet_khac() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let [first, broken, third] =
            ["https://push.example/a", "https://push.example/b", "https://push.example/c"];
        for endpoint in [first, broken, third] {
            subscribe(&fx, endpoint).await;
        }
        fx.push_broken.lock().unwrap().insert(broken.to_owned());

        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "wp-1")).await.unwrap();
        // Chạy job nhiều lượt, ép mọi lượt thử lại tới hạn: không trình duyệt nào nhận hai lần.
        for _ in 0..3 {
            run_jobs(&fx.app).await;
            super::schedule::make_due(&fx.app, "notifications.deliver").await;
        }
        assert_eq!(received(&fx, first), 1);
        assert_eq!(received(&fx, third), 1);
        assert_eq!(received(&fx, broken), 0);
        assert_eq!(statuses(&fx.app, "wp-1").await["web_push"].0, "sent");
        // Không còn job gửi nào chờ; chạy lại thật job đã xong của tin: không trình duyệt nào nhận lần hai.
        assert_eq!(pending_deliveries(&fx).await, 0);
        rerun_deliveries(&fx).await;
        assert_eq!(pending_deliveries(&fx).await, 1, "job web push của tin được xếp lại");
        run_jobs(&fx.app).await;
        assert_eq!(pending_deliveries(&fx).await, 0);
        assert_eq!(received(&fx, first), 1);
        assert_eq!(received(&fx, third), 1);
        assert_eq!(received(&fx, broken), 0);
        // Lỗi tạm thời không gỡ đăng ký.
        assert_eq!(endpoints(&fx).await.len(), 3);

        // Dịch vụ đẩy báo mất một trình duyệt (410): gỡ nó; hai trình duyệt kia vẫn nhận, mỗi cái một lần.
        fx.push_broken.lock().unwrap().clear();
        fx.web_push.mark_gone(third);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "wp-2")).await.unwrap();
        run_jobs(&fx.app).await;
        run_jobs(&fx.app).await;
        assert_eq!(received(&fx, first), 2);
        assert_eq!(received(&fx, broken), 1);
        assert_eq!(received(&fx, third), 1);
        let mut left = endpoints(&fx).await;
        left.sort();
        assert_eq!(left, [first, broken]);
    })
    .await
    .unwrap();
}

/// Mọi trình duyệt lỗi tạm thời: chưa ai nhận nên job thử lại; lần sau mỗi trình duyệt nhận đúng một lần.
#[tokio::test]
async fn moi_trinh_duyet_loi_tam_thi_thu_lai_khong_trung() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let [first, second] = ["https://push.example/x", "https://push.example/y"];
        for endpoint in [first, second] {
            subscribe(&fx, endpoint).await;
        }
        fx.push_broken.lock().unwrap().insert(first.to_owned());
        fx.push_broken.lock().unwrap().insert(second.to_owned());
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "wp-3")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.web_push.count(), 0);
        assert_eq!(statuses(&fx.app, "wp-3").await["web_push"].0, "queued");

        fx.push_broken.lock().unwrap().clear();
        super::schedule::make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        super::schedule::make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        assert_eq!(statuses(&fx.app, "wp-3").await["web_push"].0, "sent");
        assert_eq!(received(&fx, first), 1);
        assert_eq!(received(&fx, second), 1);
    })
    .await
    .unwrap();
}

/// Một trình duyệt bị dịch vụ đẩy từ chối hẳn (lỗi vĩnh viễn) trong khi hai trình duyệt kia nhận: tin `sent`, mỗi
/// trình duyệt tốt nhận đúng một lần, không thử lại.
#[tokio::test]
async fn trinh_duyet_bi_tu_choi_han_khong_lam_hong_cac_trinh_duyet_khac() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let [first, rejected, third] =
            ["https://push.example/p", "https://push.example/rejected", "https://push.example/q"];
        for endpoint in [first, rejected, third] {
            subscribe(&fx, endpoint).await;
        }
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "wp-4")).await.unwrap();
        for _ in 0..3 {
            run_jobs(&fx.app).await;
            super::schedule::make_due(&fx.app, "notifications.deliver").await;
        }
        assert_eq!(received(&fx, first), 1);
        assert_eq!(received(&fx, third), 1);
        assert_eq!(statuses(&fx.app, "wp-4").await["web_push"].0, "sent");
        assert_eq!(pending_deliveries(&fx).await, 0);

        // Chỉ còn trình duyệt bị từ chối: tin `failed` với mã lỗi của dịch vụ, không thử lại.
        fx.web_push.mark_gone(first);
        fx.web_push.mark_gone(third);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "wp-5")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(statuses(&fx.app, "wp-5").await["web_push"].0, "failed");
        assert_eq!(pending_deliveries(&fx).await, 0);
        assert_eq!(endpoints(&fx).await, [rejected]);
    })
    .await
    .unwrap();
}
