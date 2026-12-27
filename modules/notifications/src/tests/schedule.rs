//! Giờ yên lặng, gom email (digest), gửi lại tin lỗi, hết lượt thử thì `failed`, đánh dấu chưa đọc — qua REST và
//! MCP, cả SQLite và Postgres.

use super::*;
use autoxide_kernel::unstable::db::SqlQueries as _;

/// Cho mọi job `kind` đang chờ chạy ngay (job hẹn giờ trong tương lai: giờ yên lặng, lượt gom).
pub(super) async fn make_due(app: &TestApp, kind: &str) {
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql("UPDATE notifications_jobs SET run_at = :now WHERE kind = :kind AND completed_at IS NULL")
        .bind("now", Timestamp::now())
        .bind("kind", kind.to_owned())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Dòng nhật ký gửi của khoá `key` trên kênh `channel`.
async fn message(app: &TestApp, key: &str, channel: &str) -> Value {
    let (status, page) = call(app, "GET", "/messages?limit=200", "admin", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["dedupe_key"] == key && row["channel"] == channel)
        .cloned()
        .unwrap_or_else(|| panic!("no {channel} message for {key}: {page}"))
}

async fn mcp_tool(app: &TestApp, who: &str, name: &str, input: Value) -> (bool, String) {
    let client = app.mcp(who).await.unwrap();
    let result = client
        .call_tool(autoxide_testkit::tool(&format!("notifications.{name}"), input))
        .await
        .unwrap();
    (result.is_error == Some(true), format!("{result:?}"))
}

/// Tin bảo mật trên kênh đẩy: giờ yên lặng không giữ lại.
const SECURITY_PUSH: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::WebPush],
    template("shop.security_push", "Alert", "Alert body", "Alert"),
);

#[tokio::test]
async fn cai_dat_gio_yen_lang_va_gom_tin_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let (status, initial) = call(&fx.app, "GET", "/me/delivery-settings", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{initial}");
        assert_eq!(initial["data"]["digest"], "off");
        assert!(initial["data"]["quiet_start"].is_null());
        assert!(initial["data"]["updated_at"].is_null());

        // Mọi lỗi báo một lần.
        let bad = json!({"quiet_start": "25:00", "time_zone": "Mars/Base", "digest": "weekly"});
        let (status, problem) =
            call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields.len(), 3, "{problem}");
        assert!(fields.contains(&"quiet_end") && fields.contains(&"time_zone"), "{problem}");

        let good = json!({"quiet_start": "22:00", "quiet_end": "07:00", "time_zone": "Asia/Ho_Chi_Minh", "digest": "daily"});
        let (status, saved) =
            call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(good.clone())).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["quiet_start"], "22:00");
        assert_eq!(saved["data"]["digest"], "daily");
        // Gửi lại cùng giá trị: như cũ.
        let (status, _) = call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(good)).await;
        assert_eq!(status, StatusCode::OK);
        // Mỗi người một cài đặt.
        let (_, admin) = call(&fx.app, "GET", "/me/delivery-settings", "admin", None).await;
        assert_eq!(admin["data"]["digest"], "off");

        // MCP: cùng service.
        let (error, text) = mcp_tool(&fx.app, "alice", "get_my_delivery_settings", json!({})).await;
        assert!(!error && text.contains("Asia/Ho_Chi_Minh"), "{text}");
        let (error, text) = mcp_tool(
            &fx.app,
            "alice",
            "set_my_delivery_settings",
            json!({"digest": "hourly"}),
        )
        .await;
        assert!(!error && text.contains("hourly"), "{text}");
        let (_, after) = call(&fx.app, "GET", "/me/delivery-settings", "alice", None).await;
        assert!(after["data"]["quiet_start"].is_null(), "thay cả cài đặt: {after}");
        let (error, text) = mcp_tool(
            &fx.app,
            "alice",
            "set_my_delivery_settings",
            json!({"quiet_start": "22:00"}),
        )
        .await;
        assert!(error, "{text}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gio_yen_lang_giu_tin_day_toi_luc_het() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.declare(SECURITY_PUSH).unwrap();
        let subscription = json!({"endpoint": "https://fcm.googleapis.com/send/abc", "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let (status, _) =
            call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(subscription)).await;
        assert_eq!(status, StatusCode::CREATED);
        // Khung yên lặng (UTC) chứa lúc này: từ một giờ trước tới hai giờ sau.
        let hour = Timestamp::now().as_unix_seconds().div_euclid(3600).rem_euclid(24);
        let quiet = json!({
            "quiet_start": format!("{:02}:00", (hour + 23) % 24),
            "quiet_end": format!("{:02}:00", (hour + 2) % 24),
            "time_zone": "UTC",
        });
        let (status, body) = call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(quiet)).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SECURITY_PUSH, "alert-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        run_jobs(&fx.app).await;
        // Tin bảo mật đi ngay; tin giao dịch trên kênh đẩy chờ; email và hộp thư không bị giữ.
        assert_eq!(fx.web_push.count(), 1);
        let held = message(&fx.app, "push-1", "web_push").await;
        assert_eq!(held["status"], "queued", "{held}");
        assert!(held["deliver_after"].is_string(), "{held}");
        assert!(message(&fx.app, "alert-1", "web_push").await["deliver_after"].is_null());
        assert_eq!(message(&fx.app, "order-1", "email").await["status"], "sent");
        assert_eq!(fx.mails.sent().len(), 1);

        // Hết giờ yên lặng: job tới hạn và gửi.
        make_due(&fx.app, "notifications.deliver").await;
        run_jobs(&fx.app).await;
        assert_eq!(fx.web_push.count(), 2);
        assert_eq!(message(&fx.app, "push-1", "web_push").await["status"], "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gom_email_thanh_mot_mail_tong_hop() {
    TestDatabase::run(async |test| {
        // Đứng yên giữa giờ: qua đầu giờ thì lượt gom tới hạn trước lúc test hỏi.
        test.clock().set(Timestamp::from_utc(2031, 6, 4, 8, 30, 0).unwrap());
        let fx = fixture(test).await;
        let digest = json!({"digest": "hourly"});
        let (status, _) =
            call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(digest)).await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "d-1")).await.unwrap();
        let second = Notification::new(
            SHIPPED.key(),
            Recipient::User(Uuid::from_u128(2)),
            json!({"code": "DH002"}),
            "d-2",
        )
        .link("/orders/DH002");
        fx.notifier.notify(DEFAULT_TENANT, second).await.unwrap();
        // Tin bảo mật không bị gom.
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "signin-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1, "chỉ tin bảo mật đi ngay");
        assert_eq!(mails[0].subject, "New sign-in");
        assert_eq!(message(&fx.app, "d-1", "email").await["status"], "batched");
        // Hộp thư vẫn nhận ngay.
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 3, "{inbox}");
        let (_, batched) = call(&fx.app, "GET", "/messages?status=batched", "admin", None).await;
        assert_eq!(batched["data"].as_array().unwrap().len(), 2, "{batched}");

        // Tới lượt gom: một mail tổng hợp, các tin đã gom thành `sent` kèm ID của nó.
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 2, "{mails:?}");
        let summary = &mails[1];
        assert_eq!(summary.to, "alice@example.com");
        assert_eq!(summary.to_user, Some(Uuid::from_u128(2)));
        assert_eq!(summary.subject, "2 new notifications");
        assert!(summary.text.contains("Order DH001 shipped"), "{}", summary.text);
        assert!(summary.text.contains("/orders/DH002"), "{}", summary.text);
        let first = message(&fx.app, "d-1", "email").await;
        assert_eq!(first["status"], "sent");
        let reference = first["provider_reference"].as_str().unwrap();
        assert!(reference.starts_with("digest:"), "{first}");
        let digest_id = reference.trim_start_matches("digest:");
        let (status, row) =
            call(&fx.app, "GET", &format!("/messages/{digest_id}"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{row}");
        assert_eq!(row["data"]["kind"], "notifications.digest");
        assert_eq!(row["data"]["status"], "sent");

        // Chạy lại lượt gom: không còn tin nào, không gửi thêm.
        fx.app.modules().worker(1).unwrap().run_once().await.unwrap();
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_email_tong_hop_thi_tin_gom_bi_bo_qua() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let digest = json!({"digest": "daily"});
        call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(digest)).await;
        let off = json!({"items": [{"target": "kind:notifications.digest", "channel": "email", "enabled": false}]});
        let (status, body) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "d-1")).await.unwrap();
        make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());
        let row = message(&fx.app, "d-1", "email").await;
        assert_eq!((row["status"].as_str(), row["skip_reason"].as_str()), (Some("skipped"), Some("preference_off")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_luot_thu_thi_failed_roi_gui_lai_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let row = message(&fx.app, "order-1", "email").await;
        assert_eq!(row["status"], "queued", "lỗi tạm thời: còn chờ thử lại: {row}");
        // Tới lượt chạy cuối (đã chạy 9 lần).
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE notifications_jobs SET attempts = 9, run_at = :now WHERE kind = 'notifications.deliver' AND completed_at IS NULL")
            .bind("now", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        let row = message(&fx.app, "order-1", "email").await;
        assert_eq!(row["status"], "failed", "{row}");
        assert_eq!(row["error_code"], "attempts_exhausted", "{row}");
        let id = row["id"].as_str().unwrap().to_owned();

        // Gửi lại: cần `notifications.send`; tin không có → 404.
        let (status, _) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) =
            call(&fx.app, "POST", &format!("/messages/{}/retry", Uuid::now_v7()), "admin", None)
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        fx.flaky.fail(false);
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
        assert_eq!(retried["data"]["status"], "queued");
        assert!(retried["data"]["error_code"].is_null());
        // Gọi lại khi còn chờ: như cũ.
        let (status, again) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!((status, &again["data"]["status"]), (StatusCode::OK, &json!("queued")));
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1);
        assert_eq!(message(&fx.app, "order-1", "email").await["status"], "sent");
        // Tin đã gửi không gửi lại được (REST và MCP).
        let (status, problem) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "notifications.message_not_retryable");
        let (error, text) = mcp_tool(&fx.app, "admin", "retry_message", json!({"id": id})).await;
        assert!(error && text.contains("message_not_retryable"), "{text}");
        // Người thiếu `notifications.send` không thấy tool.
        let alice = fx.app.mcp("alice").await.unwrap();
        let hidden = alice
            .call_tool(autoxide_testkit::tool("notifications.retry_message", json!({"id": id})))
            .await;
        assert!(hidden.is_err(), "{hidden:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_gui_lai_tin_loi() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE notifications_jobs SET attempts = 9 WHERE kind = 'notifications.deliver'")
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        let id = message(&fx.app, "order-1", "email").await["id"].as_str().unwrap().to_owned();
        fx.flaky.fail(false);
        let (error, text) = mcp_tool(&fx.app, "admin", "retry_message", json!({"id": id})).await;
        assert!(!error && text.contains("queued"), "{text}");
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_dau_chua_doc_lai() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        let id = inbox["data"][0]["id"].as_str().unwrap().to_owned();
        let (status, read) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{id}"),
            "alice",
            Some(json!({"read": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert!(read["data"]["read_at"].is_string());
        let (_, unread) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{id}"),
            "alice",
            Some(json!({"read": false})),
        )
        .await;
        assert!(unread["data"]["read_at"].is_null(), "{unread}");
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 1);
        // Người khác không đổi được.
        let (status, _) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{id}"),
            "admin",
            Some(json!({"read": true})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (error, text) =
            mcp_tool(&fx.app, "alice", "update_inbox_item", json!({"id": id, "read": true})).await;
        assert!(!error, "{text}");
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 0);
    })
    .await
    .unwrap();
}

/// Tin gom tới cùng lúc job gom đang chạy: không tin nào bị bỏ lại `batched`, không tin nào vào hai mail.
#[tokio::test]
async fn gom_dong_thoi_khong_mat_khong_trung() {
    TestDatabase::run(async |test| {
        let fx = fixture_with(test, "1000").await;
        let digest = json!({"digest": "hourly"});
        call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(digest)).await;
        for round in 0..3 {
            let sends = (0..5).map(|index| {
                fx.notifier
                    .notify(DEFAULT_TENANT, to_alice(&SHIPPED, &format!("c-{round}-{index}")))
            });
            let digest_runs = async {
                make_due(&fx.app, "notifications.digest").await;
                fx.app.modules().worker(4).unwrap().blocked_delay(Duration::ZERO).run_once().await
            };
            let (sent, ran) = tokio::join!(futures_util::future::join_all(sends), digest_runs);
            assert!(sent.iter().all(Result::is_ok), "{sent:?}");
            ran.unwrap();
        }
        // Mọi lượt gom còn lại tới hạn.
        for _ in 0..3 {
            make_due(&fx.app, "notifications.digest").await;
            run_jobs(&fx.app).await;
        }
        let (_, page) =
            call(&fx.app, "GET", "/messages?channel=email&limit=200", "admin", None).await;
        let rows = page["data"].as_array().unwrap();
        let items: Vec<&Value> =
            rows.iter().filter(|row| row["kind"] == "shop.order_shipped").collect();
        assert_eq!(items.len(), 15);
        assert!(items.iter().all(|row| row["status"] == "sent"), "{page}");
        // Mỗi tin nằm trong đúng một mail tổng hợp; tổng số tin của các mail bằng 15.
        let summaries: Vec<&Value> =
            rows.iter().filter(|row| row["kind"] == "notifications.digest").collect();
        let mut total = 0;
        for summary in &summaries {
            let id = summary["id"].as_str().unwrap();
            total += items
                .iter()
                .filter(|row| row["provider_reference"] == format!("digest:{id}"))
                .count();
        }
        assert_eq!(total, 15, "{page}");
        assert_eq!(fx.mails.sent().len(), summaries.len());
    })
    .await
    .unwrap();
}

/// Hai lệnh gửi lại cùng lúc: một job gửi, một mail.
#[tokio::test]
async fn gui_lai_dong_thoi_chi_mot_mail() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE notifications_jobs SET attempts = 9 WHERE kind = 'notifications.deliver'")
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        let id = message(&fx.app, "order-1", "email").await["id"].as_str().unwrap().to_owned();
        fx.flaky.fail(false);
        let uri = format!("/messages/{id}/retry");
        let (first, second) = tokio::join!(
            call(&fx.app, "POST", &uri, "admin", None),
            call(&fx.app, "POST", &uri, "admin", None)
        );
        for (status, body) in [&first, &second] {
            assert!(
                *status == StatusCode::OK || body["code"] == "notifications.message_busy",
                "{status} {body}"
            );
        }
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 1);
        assert_eq!(message(&fx.app, "order-1", "email").await["status"], "sent");
    })
    .await
    .unwrap();
}

/// Tin gửi tay của một loại nay chỉ máy chủ gửi (ghi từ trước khi loại bị chặn gửi tay) không gửi lại được; tin cùng
/// loại do máy chủ gửi thì vẫn gửi lại được.
#[tokio::test]
async fn tin_gui_tay_cua_loai_chi_may_chu_gui_khong_gui_lai_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.flaky.fail(true);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "old-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let id = message(&fx.app, "old-1", "email").await["id"].as_str().unwrap().to_owned();
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE notifications_messages SET status = 'failed', reason = 'manual', kind = 'notifications.platform_notice' WHERE dedupe_key = 'old-1'")
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, problem) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["code"], "automatic", "{problem}");

        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        transaction
            .sql("UPDATE notifications_messages SET reason = 'role' WHERE dedupe_key = 'old-1'")
            .execute()
            .await
            .unwrap();
        // Job gửi cũ coi như đã xong (hết lượt), để gửi lại thêm được job mới.
        transaction
            .sql("UPDATE notifications_jobs SET completed_at = :now WHERE kind = 'notifications.deliver' AND completed_at IS NULL")
            .bind("now", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
        assert_eq!(retried["data"]["status"], "queued");
    })
    .await
    .unwrap();
}
