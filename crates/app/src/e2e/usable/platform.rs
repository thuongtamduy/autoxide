//! Phần nền tảng dùng được qua API (cả SQLite và Postgres): thông báo (mẫu nháp, nhật ký gửi, push
//! trình duyệt); webhook gửi lại.

use autoxide_notifications::api::{
    Category, Channel, NotificationKind, NotificationTemplate, Notifier,
};
use autoxide_testkit::{FakeProviderServer, TestDatabase};
use serde_json::{Value, json};

use super::kit::{ADMIN, DRAIN_CONCURRENCY, app_with, call_tool, drain, expect, get, id};

// Loại của module "khác" (mọi loại `notifications` tự khai đều chỉ máy chủ gửi hay khoá mẫu). Bọc
// `NotificationTemplate::new` trong `const fn` để `cargo xtask check` không đòi bản dịch cho loại chỉ có trong test.
const fn template(
    key: &'static str,
    title: &'static str,
    body: &'static str,
) -> NotificationTemplate {
    NotificationTemplate::new(key, title, body, title)
}

const WELCOME: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    template("e2e.welcome", "Welcome", "Welcome aboard."),
);

#[tokio::test]
async fn thong_bao_mau_nhap_nhat_ky_gui_va_push() {
    TestDatabase::run(async |test| {
        let app = app_with(test, |builder| builder).await;
        get(&app, "/api/v1/notifications/branding").await;
        call_tool(&app, ADMIN, "notifications.list_kinds", json!({})).await;

        app.api::<dyn Notifier>().unwrap().declare(WELCOME).unwrap();
        let kinds = get(&app, "/api/v1/notifications/kinds").await;
        // Loại có kênh email mà khách được thay mẫu và gửi tay được.
        let kind = WELCOME.key();
        assert!(kinds.to_string().contains(kind), "{kinds}");
        let draft = format!("/api/v1/notifications/templates/{kind}/email/en/draft");
        let body = json!({"subject": "Hello", "body_text": "Hello there"});
        expect(&app, "PUT", &draft, ADMIN, Some(body), 200).await;
        get(&app, &draft).await;
        expect(&app, "DELETE", &draft, ADMIN, None, 204).await;

        let send = json!({"kind": kind, "recipient": {"email": "x@example.com"}, "dedupe_key": "usable-1"});
        expect(&app, "POST", "/api/v1/notifications/messages", ADMIN, Some(send), 200).await;
        drain(&app).await;
        let messages = call_tool(&app, ADMIN, "notifications.list_messages", json!({})).await;
        let message = messages[0]["id"].as_str().unwrap_or_else(|| panic!("{messages}")).to_owned();
        get(&app, &format!("/api/v1/notifications/messages/{message}")).await;

        let subscription = json!({"endpoint": "https://fcm.googleapis.com/fcm/send/abc",
                                  "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let created = expect(&app, "POST", "/api/v1/notifications/me/push-subscriptions", ADMIN, Some(subscription), 201).await;
        let path = format!("/api/v1/notifications/me/push-subscriptions/{}", id(&created));
        expect(&app, "DELETE", &path, ADMIN, None, 204).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn webhook_giao_roi_gui_lai() {
    TestDatabase::run(async |test| {
        let server = FakeProviderServer::start().await.unwrap();
        server.reply("POST", "/hook", 200, json!({}));
        // Mỗi việc dưới đây sinh vài event cùng tới một endpoint (`*`). Giới hạn gửi đồng thời theo endpoint (mặc định
        // 2) nhỏ hơn số job `drain` chạy một vòng thì lần gửi thứ ba tự hoãn ~1 giây và `drain` dừng khi nó còn
        // `pending`: gửi lại nó bị 409. Giới hạn bằng số job một vòng thì mọi lần gửi chạy ngay; giới hạn có test
        // riêng trong module webhooks.
        let concurrency = DRAIN_CONCURRENCY.to_string();
        let app = app_with(test, |builder| {
            builder
                .setting("AUTOXIDE_WEBHOOKS_ALLOW_HTTP", "true")
                .setting("AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true")
                .setting("AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY", &concurrency)
        })
        .await;
        let hook = json!({"url": format!("{}/hook", server.url()), "events": ["*"]});
        expect(&app, "POST", "/api/v1/webhooks", ADMIN, Some(hook), 201).await;
        // Một việc của module khác sinh event để giao: tạo loại đơn vị tổ chức.
        let kind = json!({"code": "kiosk", "name": "Kiosk"});
        expect(&app, "POST", "/api/v1/organizations/unit-types", ADMIN, Some(kind), 201).await;
        drain(&app).await;
        let deliveries = get(&app, "/api/v1/webhooks/deliveries").await;
        // Giao thành công cả, rồi mới gửi lại.
        let all = deliveries["data"].as_array().unwrap_or_else(|| panic!("{deliveries}"));
        assert!(!all.is_empty(), "{deliveries}");
        assert!(all.iter().all(|row| row["status"] == "succeeded"), "{deliveries}");
        let delivery: Value = deliveries["data"][0]["id"].clone();
        assert!(delivery.is_string(), "{deliveries}");
        let delivery = delivery.as_str().unwrap();
        expect(
            &app,
            "POST",
            &format!("/api/v1/webhooks/deliveries/{delivery}/redeliver"),
            ADMIN,
            None,
            202,
        )
        .await;
        drain(&app).await;
        call_tool(&app, ADMIN, "webhooks.redeliver", json!({"id": delivery})).await;
        assert!(server.take_requests().len() >= 2);
    })
    .await
    .unwrap();
}
