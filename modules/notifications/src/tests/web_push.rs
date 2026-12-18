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
        let [first, broken, third] = [
            "https://fcm.googleapis.com/a",
            "https://fcm.googleapis.com/b",
            "https://fcm.googleapis.com/c",
        ];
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
        let [first, second] = ["https://fcm.googleapis.com/x", "https://fcm.googleapis.com/y"];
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
        let [first, rejected, third] = [
            "https://fcm.googleapis.com/p",
            "https://fcm.googleapis.com/rejected",
            "https://fcm.googleapis.com/q",
        ];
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

/// Endpoint chỉ nhận trên dịch vụ đẩy được phép (`AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS`, mặc định FCM / Mozilla / WNS /
/// Apple): host con của dịch vụ được; URL công khai khác, tên miền khác chỉ chứa tên dịch vụ, host chỉ trùng đuôi chữ
/// (không qua dấu chấm), cổng lạ, `http`, userinfo, IP thì 422. Endpoint được lưu ở dạng đã chuẩn hoá.
#[tokio::test]
async fn endpoint_chi_tren_dich_vu_day_duoc_phep() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        subscribe(&fx, "https://updates.push.services.mozilla.com/wpush/v2/abc").await;
        subscribe(&fx, "https://web.push.apple.com/QGx").await;
        for endpoint in [
            "https://push.example/send/abc",
            "https://evilfcm.googleapis.com.example/x",
            "https://notpush.apple.com.evil/x",
            "https://xpush.apple.com/x",
            "https://fcm.googleapis.com:8443/fcm/send/x",
            "https://evilfcm.googleapis.com/x",
            "http://fcm.googleapis.com/fcm/send/x",
            "https://user@fcm.googleapis.com/fcm/send/x",
            "https://fcm.googleapis.com./fcm/send/x",
            "https://142.250.0.1/fcm/send/x",
        ] {
            let body = json!({"endpoint": endpoint, "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
            let (status, problem) =
                call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{endpoint}: {problem}");
            assert_eq!(problem["code"], "notifications.push_subscription_invalid", "{endpoint}");
        }
        assert_eq!(endpoints(&fx).await.len(), 2);
        // `\` là `/` với URL https: bộ gửi gọi đúng host đã kiểm, nên lưu bản chuẩn hoá chứ không lưu chuỗi gốc.
        subscribe(&fx, "https://FCM.googleapis.com\\@evil.example/x").await;
        assert!(endpoints(&fx).await.contains(&"https://fcm.googleapis.com/@evil.example/x".to_owned()));
    })
    .await
    .unwrap();
}

/// Đủ `MAX_DEVICES` mà có đăng ký trên dịch vụ không còn được phép: gỡ đăng ký đó trước, kể cả khi nó vừa dùng gần
/// nhất — đăng ký không gửi được không chiếm chỗ của trình duyệt thật.
#[tokio::test]
async fn dang_ky_ngoai_danh_sach_bi_go_truoc_khi_qua_tran() {
    use crate::entity::PushSubscription;
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        for n in 0..10 {
            subscribe(&fx, &format!("https://fcm.googleapis.com/n{n}")).await;
        }
        let stale = "https://push.example/old";
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .update::<PushSubscription>()
            .set(PushSubscription::ENDPOINT, stale.to_owned())
            .set(PushSubscription::LAST_USED_AT, Some(Timestamp::now()))
            .filter(PushSubscription::ENDPOINT.eq("https://fcm.googleapis.com/n9".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        subscribe(&fx, "https://fcm.googleapis.com/new").await;
        let kept = endpoints(&fx).await;
        assert_eq!(kept.len(), 10);
        assert!(!kept.contains(&stale.to_owned()));
        assert!(kept.contains(&"https://fcm.googleapis.com/n0".to_owned()));
    })
    .await
    .unwrap();
}

/// Nhà vận hành tự chạy dịch vụ đẩy: đặt `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` thì host đó (và host con) được nhận; danh
/// sách thay hẳn mặc định, nên host mặc định không nằm trong danh sách mới bị từ chối.
#[tokio::test]
async fn host_them_qua_cau_hinh_duoc_nhan() {
    TestDatabase::run(async |test| {
        let extra = Extra { push_hosts: Some("push.selfhosted.example"), ..Extra::default() };
        let fx = fixture_extra(test, "20", None, false, None, extra).await;
        subscribe(&fx, "https://push.selfhosted.example/send/abc").await;
        subscribe(&fx, "https://eu.push.selfhosted.example/send/abc").await;
        let body = json!({"endpoint": "https://fcm.googleapis.com/fcm/send/x", "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let (status, problem) =
            call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "notifications.push_subscription_invalid");
        assert_eq!(endpoints(&fx).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Đăng ký đã lưu mà host không còn trong danh sách (lưu trước khi có danh sách, hay nhà vận hành thu hẹp nó): lúc gửi
/// không gọi tới; đăng ký hợp lệ khác vẫn nhận. Không còn trình duyệt nào hợp lệ thì tin là `no_address`.
#[tokio::test]
async fn luc_gui_kiem_lai_host_cua_dang_ky() {
    use crate::entity::PushSubscription;
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let [good, old] = ["https://fcm.googleapis.com/good", "https://fcm.googleapis.com/old"];
        subscribe(&fx, good).await;
        subscribe(&fx, old).await;
        let stale = "https://push.example/old";
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .update::<PushSubscription>()
            .set(PushSubscription::ENDPOINT, stale.to_owned())
            .filter(PushSubscription::ENDPOINT.eq(old.to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "host-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(received(&fx, good), 1);
        assert_eq!(received(&fx, stale), 0);
        assert_eq!(statuses(&fx.app, "host-1").await["web_push"].0, "sent");

        // Chỉ còn đăng ký ngoài danh sách.
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .delete::<PushSubscription>()
            .filter(PushSubscription::ENDPOINT.eq(good.to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "host-2")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(received(&fx, stale), 0);
        let row = &statuses(&fx.app, "host-2").await["web_push"];
        assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()));
        // Đăng ký không bị gỡ: mở lại host thì trình duyệt đó nhận lại.
        assert_eq!(endpoints(&fx).await, [stale]);
    })
    .await
    .unwrap();
}
