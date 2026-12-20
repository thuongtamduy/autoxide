//! Kênh đẩy cho ứng dụng di động, cả SQLite và Postgres: đăng ký / xem / gỡ token của
//! chính mình (token lưu mã hoá, không trả lại), token hết hiệu lực bị xoá, tin giao dịch tới thiết bị đã
//! đăng ký — cùng luật như web push.

use super::*;

const MOBILE_READY: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::MobilePush],
    template("shop.app_ready", "Order ready", "Order {code} is ready.", "Order {code} ready"),
);

async fn register(fx: &Fixture, who: &str, token: &str) -> String {
    let device =
        json!({"platform": "ios", "token": token, "app_id": "com.example.shop", "locale": "vi"});
    let (status, created) = call(&fx.app, "POST", "/me/device-tokens", who, Some(device)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn token_cua_chinh_minh_va_token_het_hieu_luc_bi_xoa() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let first = register(&fx, "alice", "apns-token-1").await;
        let second = register(&fx, "alice", "apns-token-2").await;
        // Đăng ký lại cùng token: cùng dòng.
        assert_eq!(register(&fx, "alice", "apns-token-1").await, first);
        let (status, list) = call(&fx.app, "GET", "/me/device-tokens", "alice", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["data"].as_array().unwrap().len(), 2);
        assert!(!list.to_string().contains("apns-token"), "{list}");
        // Người khác không thấy, không gỡ được thiết bị của alice.
        let (_, other) = call(&fx.app, "GET", "/me/device-tokens", "admin", None).await;
        assert!(other["data"].as_array().unwrap().is_empty());
        let (status, _) =
            call(&fx.app, "DELETE", &format!("/me/device-tokens/{second}"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Token lưu đã mã hoá.
        let stored = all_tenants(fx.app.database())
            .read()
            .find::<crate::entity::DeviceToken>()
            .all()
            .await
            .unwrap();
        assert!(stored.iter().all(|row| row.token.starts_with("sealed:")));

        // Nhà cung cấp báo token 1 hết hiệu lực: xoá; token 2 vẫn nhận.
        fx.mobile_push.mark_gone("apns-token-1");
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "m-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mobile_push.count(), 1);
        assert_eq!(statuses(&fx.app, "m-1").await["mobile_push"].0, "sent");
        let (_, list) = call(&fx.app, "GET", "/me/device-tokens", "alice", None).await;
        let ids: Vec<&str> = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [second.as_str()]);
        // Gỡ thiết bị cuối: lần sau kênh di động không có địa chỉ.
        let (status, _) =
            call(&fx.app, "DELETE", &format!("/me/device-tokens/{second}"), "alice", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "m-2")).await.unwrap();
        assert!(
            outcome
                .skipped
                .iter()
                .any(|skip| skip.channel == Channel::MobilePush
                    && skip.reason == SkipReason::NoAddress),
            "{outcome:?}"
        );

        // Tool MCP chỉ đọc: thiết bị của chính người gọi.
        let client = fx.app.mcp("alice").await.unwrap();
        let listed = client
            .call_tool(autoxide_testkit::tool("notifications.list_my_devices", json!({})))
            .await
            .unwrap();
        assert_ne!(listed.is_error, Some(true), "{listed:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tin_giao_dich_toi_thiet_bi_da_dang_ky() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.declare(MOBILE_READY).unwrap();
        // Chưa có thiết bị: kênh di động bị bỏ qua vì không có địa chỉ.
        let outcome =
            fx.notifier.notify(DEFAULT_TENANT, to_alice(&MOBILE_READY, "ready-1")).await.unwrap();
        assert!(outcome.message_ids.is_empty());
        assert_eq!(outcome.skipped[0].reason, SkipReason::NoAddress);

        register(&fx, "alice", "fcm-token-1").await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&MOBILE_READY, "ready-2")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mobile_push.count(), 1);
        assert_eq!(fx.mobile_push.sent.lock().unwrap()[0].1.body, "Order DH001 ready");
        assert_eq!(statuses(&fx.app, "ready-2").await["mobile_push"].0, "sent");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_ky_cung_token_dong_thoi_van_gui_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        // Ứng dụng đăng ký lại token hai lần cùng lúc (mở app, làm mới token). Postgres từng cho cả
        // hai cùng thấy "chưa có": bản mã gắn ID của bên thua nằm trong dòng mang ID bên thắng, gửi
        // tin không giải mã được, và bên thua nhận 500.
        let (first, second) = tokio::join!(
            register(&fx, "alice", "apns-token-race"),
            register(&fx, "alice", "apns-token-race")
        );
        assert_eq!(first, second);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "m-race")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(statuses(&fx.app, "m-race").await["mobile_push"].0, "sent");
        assert_eq!(fx.mobile_push.count(), 1);
    })
    .await
    .unwrap();
}

// Duyệt hết danh sách `first` (đã có `?limit=…`) theo `next_cursor`; trả trường `field` theo thứ tự nhận.
async fn walk(fx: &Fixture, first: &str, field: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let mut uri = first.to_owned();
    loop {
        let (status, page) = call(&fx.app, "GET", &uri, "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {page}");
        let rows = page["data"].as_array().unwrap();
        assert!(rows.len() <= 2, "{page}");
        seen.extend(rows.iter().map(|row| row[field].as_str().unwrap().to_owned()));
        match page["pagination"]["next_cursor"].as_str() {
            Some(cursor) => uri = format!("{first}&cursor={cursor}"),
            None => return seen,
        }
    }
}

/// thiết bị (mới trước), loại thông báo và tuỳ chọn (theo khoá loại) là
/// một trang; theo `next_cursor` tới hết không trùng không sót, hai chiều; tool `notifications.list_my_devices`
/// và `notifications.list_kinds` cùng tham số trả đúng trang REST trả.
#[tokio::test]
async fn thiet_bi_loai_va_tuy_chon_phan_trang() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let mut devices = Vec::new();
        for index in 0..5 {
            devices.push(register(&fx, "alice", &format!("apns-token-page-{index}")).await);
        }
        assert_eq!(walk(&fx, "/me/device-tokens?limit=2&order=asc", "id").await, devices);
        let newest_first: Vec<String> = devices.iter().rev().cloned().collect();
        assert_eq!(walk(&fx, "/me/device-tokens?limit=2", "id").await, newest_first);

        let kinds = walk(&fx, "/kinds?limit=2", "key").await;
        let mut sorted = kinds.clone();
        sorted.sort();
        sorted.dedup();
        assert!(kinds.len() > 2);
        assert_eq!(kinds, sorted);
        let down = walk(&fx, "/kinds?limit=2&order=desc", "key").await;
        assert_eq!(down, kinds.iter().rev().cloned().collect::<Vec<_>>());
        assert_eq!(walk(&fx, "/me/preferences?limit=2", "kind").await, kinds);

        let client = fx.app.mcp("alice").await.unwrap();
        for (tool, uri, arguments) in [
            ("notifications.list_my_devices", "/me/device-tokens?limit=2", json!({"limit": 2})),
            (
                "notifications.list_kinds",
                "/kinds?limit=2&order=desc",
                json!({"limit": 2, "order": "desc"}),
            ),
        ] {
            let (_, rest) = call(&fx.app, "GET", uri, "alice", None).await;
            let page =
                client.call_tool(autoxide_testkit::tool(tool, arguments.clone())).await.unwrap();
            let page = page.structured_content.unwrap();
            assert_eq!(page["data"], rest["data"], "{tool}");
            assert_eq!(page["pagination"], rest["pagination"], "{tool}");
            let mut arguments = arguments;
            arguments["cursor"] = page["pagination"]["next_cursor"].clone();
            let next = client.call_tool(autoxide_testkit::tool(tool, arguments)).await.unwrap();
            let next = next.structured_content.unwrap();
            let cursor = page["pagination"]["next_cursor"].as_str().unwrap();
            let (_, rest_next) =
                call(&fx.app, "GET", &format!("{uri}&cursor={cursor}"), "alice", None).await;
            assert_eq!(next["data"], rest_next["data"], "{tool}");
        }
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá hết cửa vào vì có thể người lạ đã giữ (`locked_out`, `recovered`): token thiết bị của người đó bị
/// xoá; nhận lại cùng event không lỗi; lý do khác (tự đổi mật khẩu) giữ nguyên. Riêng `locked_out` (người khác đăng ký
/// trước chủ hộp thư) còn đặt tuỳ chọn nhận và cài đặt gửi về mặc định; `recovered` giữ chúng.
#[tokio::test]
async fn khoa_tai_khoan_go_kenh_day() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::event::{Delivered, EventHandler};
        let fx = fixture(test).await;
        register(&fx, "alice", "apns-token-1").await;
        register(&fx, "admin", "apns-token-9").await;
        let alice = Uuid::from_u128(2);
        let revoked = |reason: &str| {
            Delivered::new(
                fx.app.default_tenant(),
                "auth",
                autoxide_kernel::unstable::accounts::ACCESS_REVOKED.to_owned(),
                json!({"after": {"user_id": alice, "reason": reason}}),
            )
        };
        let listener = crate::revoked_access::AccessRevokedListener;
        let count = async || {
            all_tenants(fx.app.database())
                .read()
                .find::<crate::entity::DeviceToken>()
                .all()
                .await
                .unwrap()
                .len()
        };
        // Lựa chọn do người giữ tài khoản đặt: tắt email giao dịch, gom mail mỗi ngày.
        let off = json!({"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]});
        let (status, _) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK);
        let daily = json!({"digest": "daily"});
        let (status, _) = call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(daily)).await;
        assert_eq!(status, StatusCode::OK);
        let email_on = async || {
            let (_, page) = call(&fx.app, "GET", "/me/preferences?limit=200", "alice", None).await;
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["kind"] == "shop.order_shipped")
                .and_then(|item| {
                    item["channels"].as_array().unwrap().iter().find(|c| c["channel"] == "email")
                })
                .map(|channel| channel["enabled"].as_bool().unwrap())
                .unwrap()
        };
        let digest = async || {
            let (_, body) = call(&fx.app, "GET", "/me/delivery-settings", "alice", None).await;
            body["data"]["digest"].as_str().unwrap().to_owned()
        };
        listener.handle(&revoked("sessions_revoked")).await.unwrap();
        assert_eq!(count().await, 2);
        listener.handle(&revoked("recovered")).await.unwrap();
        assert_eq!(count().await, 1);
        assert!(!email_on().await);
        assert_eq!(digest().await, "daily");
        listener.handle(&revoked("locked_out")).await.unwrap();
        listener.handle(&revoked("locked_out")).await.unwrap();
        let (_, list) = call(&fx.app, "GET", "/me/device-tokens", "alice", None).await;
        assert!(list["data"].as_array().unwrap().is_empty(), "{list}");
        assert_eq!(count().await, 1);
        assert!(email_on().await);
        assert_eq!(digest().await, "off");
    })
    .await
    .unwrap();
}

/// Mỗi người tối đa `MAX_DEVICES` đăng ký web push và `MAX_DEVICES` token di động: đăng ký thêm gỡ cái lâu không dùng
/// nhất (event `push_subscription_removed`, lý do `limit`), và một tin tới được MỌI thiết bị còn lại.
#[tokio::test]
async fn tran_so_thiet_bi_moi_nguoi() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let max = usize::try_from(crate::devices::MAX_DEVICES).unwrap();
        let p256dh = "B".repeat(87);
        let mut browsers = Vec::new();
        for n in 0..=max {
            let body = json!({"endpoint": format!("https://fcm.googleapis.com/send/{n}"), "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}});
            let (status, created) =
                call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            browsers.push(created["data"]["id"].as_str().unwrap().to_owned());
            register(&fx, "alice", &format!("apns-token-{n}")).await;
        }
        let kept: Vec<String> = all_tenants(fx.app.database())
            .read_latest()
            .find::<crate::entity::PushSubscription>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id.to_string())
            .collect();
        assert_eq!(kept.len(), max, "{kept:?}");
        assert!(!kept.contains(&browsers[0]), "the oldest is replaced: {kept:?}");
        let (_, devices) = call(&fx.app, "GET", "/me/device-tokens", "alice", None).await;
        assert_eq!(devices["data"].as_array().unwrap().len(), max, "{devices}");
        let sql = "SELECT payload FROM notifications_events WHERE name = 'notifications.push_subscription_removed'";
        let removed: Vec<(String,)> =
            all_tenants(fx.app.database()).read_latest().sql(sql).all().await.unwrap();
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(removed.iter().all(|(payload,)| payload.contains("\"limit\"")), "{removed:?}");

        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "many-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!((fx.web_push.count(), fx.mobile_push.count()), (max, max));
    })
    .await
    .unwrap();
}

/// Hai đăng ký cùng lúc của một người đã đủ trần: lần sau chờ lần trước (khoá trong `crate::devices`), nên vẫn không quá
/// trần — cả SQLite và Postgres.
#[tokio::test]
async fn dang_ky_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let max = usize::try_from(crate::devices::MAX_DEVICES).unwrap();
        let p256dh = "B".repeat(87);
        let body = |n: usize| {
            json!({"endpoint": format!("https://fcm.googleapis.com/send/{n}"), "keys": {"p256dh": p256dh, "auth": "a".repeat(22)}})
        };
        for n in 0..max {
            let (status, created) =
                call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body(n))).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            register(&fx, "alice", &format!("apns-token-{n}")).await;
        }
        let (a, b, c, d) = tokio::join!(
            call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body(100))),
            call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(body(101))),
            register(&fx, "alice", "apns-token-100"),
            register(&fx, "alice", "apns-token-101"),
        );
        assert_eq!((a.0, b.0), (StatusCode::CREATED, StatusCode::CREATED), "{a:?} {b:?}");
        // `register` tự kiểm 201; hai token khác nhau là hai dòng khác nhau.
        assert_ne!(c, d);
        let browsers = all_tenants(fx.app.database())
            .read_latest()
            .find::<crate::entity::PushSubscription>()
            .all()
            .await
            .unwrap();
        let devices = all_tenants(fx.app.database())
            .read_latest()
            .find::<crate::entity::DeviceToken>()
            .all()
            .await
            .unwrap();
        assert_eq!((browsers.len(), devices.len()), (max, max));
    })
    .await
    .unwrap();
}
