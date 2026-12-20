//! Đường gửi cơ bản, cả SQLite và Postgres: email + hộp thư không gửi trùng, địa chỉ thô, tuỳ chọn nhận, mẫu tin
//! bảo mật, đẩy bị mất, thông báo nền tảng, giới hạn mỗi giờ, permission, tool MCP, job gửi, kênh không có bên gửi.

use autoxide_kernel::db::TenantKey;

use super::*;

#[tokio::test]
async fn email_va_hop_thu_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let outcome =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 2, "{outcome:?}");
        // Gọi lại cùng khoá: cùng các tin, không thêm.
        let again =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        assert_eq!(again.message_ids, outcome.message_ids);
        run_jobs(&fx.app).await;
        run_jobs(&fx.app).await;

        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "alice@example.com");
        // Thư gắn tài khoản người nhận: module `mail` xuất và xoá nó theo tài khoản.
        assert_eq!(mails[0].to_user, Some(Uuid::from_u128(2)));
        assert_eq!(mails[0].subject, "Order DH001 shipped");
        // Link huỷ nhận một chạm chỉ khi site là `https` (`tests/unsubscribe.rs`); site ở đây là `http`.
        assert!(mails[0].headers.is_empty(), "{:?}", mails[0].headers);

        let (status, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox["data"][0]["title"], "Order DH001 shipped");
        assert!(inbox["pagination"].is_object());
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 1);
        let id = inbox["data"][0]["id"].as_str().unwrap().to_owned();
        // Người khác không đánh dấu được tin của alice.
        let (status, _) =
            call(&fx.app, "POST", &format!("/me/inbox/{id}/read"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, read) =
            call(&fx.app, "POST", &format!("/me/inbox/{id}/read"), "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert!(read["data"]["read_at"].is_string());
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 0);
        let (_, all) = call(&fx.app, "POST", "/me/inbox/read-all", "alice", None).await;
        assert_eq!(all["data"]["updated"], 0);

        let sent = statuses(&fx.app, "order-1").await;
        assert_eq!(sent["email"].0, "sent");
        assert_eq!(sent["in_app"].0, "sent");
        let (status, _) = call(&fx.app, "GET", "/messages", "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Loại chưa khai.
        let error = fx
            .notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new("shop.nope", Recipient::User(Uuid::from_u128(2)), json!({}), "x"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "notifications.kind_unknown");
        let (status, kinds) = call(&fx.app, "GET", "/kinds", "alice", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            kinds["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind["key"] == "shop.new_sign_in" && kind["locked"] == true)
        );
    })
    .await
    .unwrap();
}

/// Thư tới địa chỉ thô không gắn tài khoản nào: không có tài khoản để xuất hay xoá theo.
#[tokio::test]
async fn thu_toi_dia_chi_tho_khong_gan_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let raw = Notification::new(
            SHIPPED.key(),
            Recipient::Email("client@example.com".to_owned()),
            json!({"code": "DH002"}),
            "raw-1",
        );
        fx.notifier.notify(DEFAULT_TENANT, raw).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "client@example.com");
        assert_eq!(mails[0].to_user, None);
    })
    .await
    .unwrap();
}

/// Khoá người nhận (`recipient_key`) của địa chỉ thô là HMAC theo khoá của khách: không phải SHA-256 trần (người đọc bản
/// xuất khách không băm thử được địa chỉ đoán trước), và cùng địa chỉ ở hai khách cho hai khoá khác nhau.
#[tokio::test]
async fn khoa_nguoi_nhan_dia_chi_tho_bam_co_khoa_theo_khach() {
    TestDatabase::run(async |test| {
        let fx = fixture_full(test, "20", None, true).await;
        let other = fx.app.tenant("other").await.unwrap();
        let address = "client@example.com";
        for tenant in [DEFAULT_TENANT, other.id()] {
            let raw = Notification::new(
                SHIPPED.key(),
                Recipient::Email(address.to_owned()),
                json!({"code": "DH003"}),
                "raw-keyed",
            );
            fx.notifier.notify(tenant, raw).await.unwrap();
        }
        // tenant-scope: test đọc dòng của cả hai khách để so khoá.
        let rows = all_tenants(fx.app.database())
            .read()
            .find::<crate::entity::Message>()
            .filter(crate::entity::Message::DEDUPE_KEY.eq("raw-keyed".to_owned()))
            .filter(crate::entity::Message::CHANNEL.eq("email".to_owned()))
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        let plain = format!("email:{}", autoxide_kernel::secret::sha256(address));
        for row in &rows {
            assert!(row.recipient_key.starts_with("email:"), "{row:?}");
            assert_ne!(row.recipient_key, plain);
            assert!(!row.recipient_key.contains(address));
            assert!(row.recipient_key.len() <= 64, "{row:?}");
        }
        assert_ne!(rows[0].recipient_key, rows[1].recipient_key);
        // Gọi lại cùng khoá ở cùng khách vẫn ra đúng tin cũ (khoá ổn định).
        let again = Notification::new(
            SHIPPED.key(),
            Recipient::Email(address.to_owned()),
            json!({"code": "DH003"}),
            "raw-keyed",
        );
        let outcome = fx.notifier.notify(DEFAULT_TENANT, again).await.unwrap();
        let first =
            rows.iter().find(|row| row.tenant_id == TenantKey::new(DEFAULT_TENANT)).unwrap();
        assert!(outcome.message_ids.contains(&first.id), "{outcome:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tuy_chon_tat_bo_qua_nhung_bao_mat_khong_tat_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let off = json!({"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]});
        let (status, prefs) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK, "{prefs}");
        assert_eq!(prefs["data"]["saved"], 1, "{prefs}");
        let (_, mine) = call(&fx.app, "GET", "/me/preferences?limit=200", "alice", None).await;
        let shipped = mine["data"].as_array().unwrap().iter().find(|kind| kind["kind"] == "shop.order_shipped").unwrap();
        assert_eq!(shipped["channels"][0]["enabled"], false);
        let locked = json!({"items": [{"target": "kind:shop.new_sign_in", "channel": "email", "enabled": false}]});
        let (status, problem) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(locked)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.preference_locked");
        let bad = json!({"items": [{"target": "kind:nope", "channel": "fax", "enabled": true}]});
        let (_, problem) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(bad)).await;
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");

        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-2")).await.unwrap();
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.skipped[0].channel, Channel::Email);
        assert_eq!(outcome.skipped[0].reason, SkipReason::PreferenceOff);
        // Tin bảo mật bỏ qua tuỳ chọn: vẫn gửi email.
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "signin-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].subject, "New sign-in");
        let (_, mine) = call(&fx.app, "GET", "/me/preferences", "alice", None).await;
        let security = mine["data"].as_array().unwrap().iter().find(|kind| kind["kind"] == "shop.new_sign_in").unwrap();
        assert_eq!(security["channels"][0]["locked"], true);
        assert_eq!(security["channels"][0]["enabled"], true);
    })
    .await
    .unwrap();
}

/// Tin bảo mật mang mã hay link bí mật: khách không thay được mẫu của nó.
#[tokio::test]
async fn mau_cua_tin_bao_mat_khong_luu_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let body = json!({"subject": "Hi", "body_text": "Hi"});
        let (status, problem) =
            call(&fx.app, "PUT", "/templates/shop.new_sign_in/email/en/draft", "admin", Some(body))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "notifications.template_locked", "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn day_bi_mat_thi_xoa_dang_ky() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let p256dh = "B".repeat(87);
        let endpoint = "https://fcm.googleapis.com/send/abc";
        let bad = json!({"endpoint": "http://insecure.example", "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}});
        let (status, problem) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.push_subscription_invalid");
        // PT-10: máy chủ nội bộ (loopback, metadata của cloud, mạng riêng, localhost) bị từ chối khi lưu.
        for internal in ["https://127.0.0.1/send", "https://169.254.169.254/latest/meta-data",
            "https://[::1]:8443/x", "https://10.0.0.5/x", "https://localhost/x", "https://push.localhost/x"]
        {
            let bad = json!({"endpoint": internal, "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}});
            let (status, problem) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(bad)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{internal}: {problem}");
            assert_eq!(problem["code"], "notifications.push_subscription_invalid");
        }
        let good = json!({"endpoint": endpoint, "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}, "expirationTime": null});
        let (status, created) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(good.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let subscription = created["data"]["id"].as_str().unwrap().to_owned();
        // Đăng ký lại cùng trình duyệt: cùng dòng.
        let (_, again) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(good)).await;
        assert_eq!(again["data"]["id"], subscription.as_str());
        let device = json!({"platform": "android", "token": "device-token-1", "app_id": "com.example.shop"});
        let (status, created) = call(&fx.app, "POST", "/me/device-tokens", "alice", Some(device)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(!created.to_string().contains("device-token-1"));
        // Secret lưu đã mã hoá.
        let stored = all_tenants(fx.app.database())
            .read()
            .find::<crate::entity::PushSubscription>()
            .one()
            .await
            .unwrap()
            .unwrap()
            .auth_secret;
        assert!(stored.starts_with("sealed:"), "{stored}");

        fx.web_push.mark_gone(endpoint);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.web_push.count(), 0);
        assert_eq!(fx.mobile_push.count(), 1);
        let sent = statuses(&fx.app, "push-1").await;
        assert_eq!(sent["web_push"], ("skipped".to_owned(), "no_address".to_owned()));
        assert_eq!(sent["mobile_push"].0, "sent");
        // Dịch vụ đẩy báo mất: đăng ký đã bị xoá.
        let (status, _) = call(&fx.app, "DELETE", &format!("/me/push-subscriptions/{subscription}"), "alice", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Không còn đăng ký: lần sau web push không có địa chỉ ngay từ đầu.
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-2")).await.unwrap();
        assert!(outcome.skipped.iter().any(|skip| skip.channel == Channel::WebPush && skip.reason == SkipReason::NoAddress));
        let (status, key) = call(&fx.app, "GET", "/public/web-push-key", "", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(key["data"]["public_key"].is_string());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thong_bao_nen_tang_toi_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let notice =
            json!({"category": "transactional", "title": "Maintenance", "body": "Sunday 02:00."});
        let (status, _) =
            call(&fx.app, "POST", "/platform-notices", "alice", Some(notice.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(
            &fx.app,
            "POST",
            "/platform-notices",
            "staff",
            Some(json!({"category": "x", "title": "", "body": "b"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");
        let (status, queued) =
            call(&fx.app, "POST", "/platform-notices", "staff", Some(notice)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        run_jobs(&fx.app).await;
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(inbox["data"].as_array().unwrap().len(), 1, "{inbox}");
        assert_eq!(inbox["data"][0]["title"], "Maintenance");
        let (_, alice) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(alice["data"].as_array().unwrap().is_empty());
        assert!(
            fx.mails
                .sent()
                .iter()
                .any(|mail| mail.to == "admin@example.com" && mail.subject == "Maintenance")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_moi_gio_khong_ap_cho_tin_bao_mat() {
    TestDatabase::run(async |test| {
        let fx = fixture_with(test, "1").await;
        assert_eq!(
            fx.notifier
                .notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-1"))
                .await
                .unwrap()
                .message_ids
                .len(),
            2
        );
        let limited = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-2")).await.unwrap();
        assert!(limited.message_ids.is_empty());
        assert!(limited.skipped.iter().all(|skip| skip.reason == SkipReason::Throttled));
        let security = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "t-3")).await.unwrap();
        assert_eq!(security.message_ids.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn permission_kiem_truoc_khi_tra() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let unknown = json!({"kind": "shop.nope", "recipient": {"user_id": Uuid::from_u128(2)}, "dedupe_key": "k"});
        let (status, _) = call(&fx.app, "POST", "/messages", "alice", Some(unknown.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(&fx.app, "POST", "/messages", "admin", Some(unknown)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["code"], "notifications.kind_unknown");
        let two = json!({"kind": "shop.order_shipped", "recipient": {"email": "a@example.com", "phone": "+84912345678"}, "dedupe_key": "k"});
        let (status, _) = call(&fx.app, "POST", "/messages", "admin", Some(two)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let missing = Uuid::now_v7();
        let (status, _) = call(&fx.app, "GET", &format!("/messages/{missing}"), "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = call(&fx.app, "GET", &format!("/messages/{missing}"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "notifications.message_not_found");

    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_dung_chung_service() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let client = fx.app.mcp("admin").await.unwrap();
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_notification",
                json!({"kind": "shop.order_shipped", "user_id": Uuid::from_u128(2), "params": {"code": "A1"}, "dedupe_key": "mcp-1"}),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        run_jobs(&fx.app).await;
        let alice = fx.app.mcp("alice").await.unwrap();
        let inbox = alice.call_tool(autoxide_testkit::tool("notifications.list_my_inbox", json!({}))).await.unwrap();
        assert!(format!("{inbox:?}").contains("Order A1 shipped"), "{inbox:?}");
        let read = alice.call_tool(autoxide_testkit::tool("notifications.mark_inbox_read", json!({}))).await.unwrap();
        assert!(format!("{read:?}").contains("updated"), "{read:?}");
        let denied = alice
            .call_tool(autoxide_testkit::tool("notifications.list_messages", json!({})))
            .await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

/// Việc của kernel thành tin trong ứng dụng: job người dùng yêu cầu đã xong → tin cho người
/// yêu cầu; ghi chú có nhắc @ → tin cho người được nhắc; event giao lại không tạo tin thứ hai.
/// Job gửi chỉ gửi tin còn `queued`: tin đã huỷ (`canceled`, vd tài khoản bị xoá hay nhóm quảng cáo bị bỏ) hay đã
/// gửi (`sent`) thì job chạy lại không gửi gì và không đổi trạng thái.
#[tokio::test]
async fn job_bo_qua_tin_khong_con_cho_gui() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "late-1")).await.unwrap();
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "late-2")).await.unwrap();
        // Trước khi job chạy: tin email của `late-1` bị huỷ, của `late-2` đã gửi (vd bởi một lần chạy khác).
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        for (key, status) in [("late-1", "canceled"), ("late-2", "sent")] {
            transaction
                .update::<crate::entity::Message>()
                .set(crate::entity::Message::STATUS, status.to_owned())
                .filter(crate::entity::Message::DEDUPE_KEY.eq(key.to_owned()))
                .filter(crate::entity::Message::CHANNEL.eq("email".to_owned()))
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty(), "{:?}", fx.mails.sent());
        assert_eq!(statuses(&fx.app, "late-1").await["email"].0, "canceled");
        assert_eq!(statuses(&fx.app, "late-2").await["email"].0, "sent");
        // Kênh trong ứng dụng của cùng thông báo vẫn đi bình thường.
        assert_eq!(statuses(&fx.app, "late-1").await["in_app"].0, "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_xong_thanh_tin_trong_ung_dung() {
    #[derive(serde::Serialize)]
    struct JobFinished {
        job_id: Uuid,
        kind: &'static str,
        label: &'static str,
        status: &'static str,
        requested_by: Uuid,
    }
    impl autoxide_kernel::event::Event for JobFinished {
        const NAME: &'static str = "kernel.job_finished";
    }
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let outbox = autoxide_kernel::event::Outbox::standalone("kernel", []);
        let alice = Uuid::from_u128(2);
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        let job = JobFinished {
            job_id: Uuid::now_v7(),
            kind: "kernel.export_list",
            label: "CSV export of content-entries",
            status: "succeeded",
            requested_by: alice,
        };
        outbox.record(&transaction, &tenant, actor, None, &job).await.unwrap();
        transaction.commit().await.unwrap();
        let dispatcher = fx.app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        run_jobs(&fx.app).await;

        let (status, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        let titles: Vec<&str> = inbox["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, ["CSV export of content-entries: succeeded"], "{inbox}");
        let (_, admin) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(admin["data"], json!([]), "tin chỉ tới đúng người");
        assert!(fx.mails.sent().is_empty(), "chỉ tin trong ứng dụng");
    })
    .await
    .unwrap();
}

const TEXTED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Sms],
    template("shop.texted", "Code", "Your code is {code}.", "Code {code}"),
);

/// Máy chủ không có bên gửi của kênh (không module nào công bố `SmsSender`): kênh tắt — tin được ghi `skipped`
/// với lý do `channel_disabled`, báo trong `skipped` của kết quả, không lỗi và không thử gửi.
#[tokio::test]
async fn kenh_khong_co_ben_gui_thi_tat() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, ADMIN_PERMISSIONS)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(TEXTED).unwrap();
        let notification = Notification::new(
            TEXTED.key(),
            Recipient::Phone("+84912345678".to_owned()),
            json!({"code": "123456"}),
            "texted-1",
        );
        let outcome = notifier.notify(DEFAULT_TENANT, notification).await.unwrap();
        assert!(outcome.message_ids.is_empty(), "{outcome:?}");
        assert_eq!(outcome.skipped.len(), 1, "{outcome:?}");
        assert_eq!(outcome.skipped[0].channel, Channel::Sms);
        assert_eq!(outcome.skipped[0].reason, SkipReason::ChannelDisabled);
        run_jobs(&app).await;
        let sent = statuses(&app, "texted-1").await;
        assert_eq!(sent["sms"], ("skipped".to_owned(), "channel_disabled".to_owned()));
    })
    .await
    .unwrap();
}
