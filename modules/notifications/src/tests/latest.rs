//! Đọc dẫn tới quyết định gửi đọc bản vừa commit (`read_latest`), không bản sao đọc có thể trễ: bản đọc bị đóng băng
//! (`TestDatabase::freeze_reads`) mà tuỳ chọn vừa tắt, thiết bị vừa đăng ký, mẫu vừa xuất bản, bản nháp vừa lưu (gửi thử), thương hiệu vừa đổi vẫn
//! có hiệu lực ngay ở lần gửi kế tiếp. Cả SQLite và Postgres.

use super::*;

/// Trạng thái (kênh → trạng thái, lý do bỏ) của tin mang khoá `key`, đọc bản vừa commit.
async fn latest_statuses(app: &TestApp, key: &str) -> HashMap<String, (String, String)> {
    all_tenants(app.database())
        .read_latest()
        .find::<crate::entity::Message>()
        .filter(crate::entity::Message::DEDUPE_KEY.eq(key.to_owned()))
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.channel, (row.status, row.skip_reason)))
        .collect()
}

#[tokio::test]
async fn quyet_dinh_gui_doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        test.freeze_reads(fx.app.database()).await.unwrap();

        // Tuỳ chọn tắt sau khi bản đọc đóng băng: tin kế tiếp bỏ email (`preference_off`).
        let off = json!({"items": [{"target": "kind:shop.order_shipped", "channel": "email", "enabled": false}]});
        let (status, _) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(off)).await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "pref-1")).await.unwrap();
        let rows = latest_statuses(&fx.app, "pref-1").await;
        assert_eq!(rows["email"], ("skipped".to_owned(), "preference_off".to_owned()), "{rows:?}");

        // Thiết bị đăng ký sau khi đóng băng: tin đẩy kế tiếp tới được nó.
        let device = json!({"platform": "ios", "token": "apns-fresh", "app_id": "com.example.shop"});
        let (status, _) = call(&fx.app, "POST", "/me/device-tokens", "alice", Some(device)).await;
        assert_eq!(status, StatusCode::CREATED);
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&PUSHED, "push-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(latest_statuses(&fx.app, "push-1").await["mobile_push"].0, "sent");
        assert_eq!(fx.mobile_push.count(), 1);

        // Bật lại email; mẫu và thương hiệu đổi sau khi đóng băng: mail kế tiếp mang bản mới.
        let on = json!({"items": [{"target": "kind:shop.order_shipped", "channel": "email", "enabled": true}]});
        let (status, _) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(on)).await;
        assert_eq!(status, StatusCode::OK);
        let template = "/templates/shop.order_shipped/email/en";
        let draft = json!({"subject": "Fresh {{ code }}", "body_text": "Fresh {{ code }}."});
        let (status, body) = call(&fx.app, "PUT", &format!("{template}/draft"), "admin", Some(draft)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(&fx.app, "POST", &format!("{template}/publish"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let branding = json!({"brand_name": "Fresh Shop", "footer_text": "Fresh footer"});
        let (status, body) = call(&fx.app, "PUT", "/branding", "admin", Some(branding)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "mail-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        let mail = mails.iter().find(|mail| mail.subject.starts_with("Fresh")).unwrap_or_else(|| panic!("{mails:?}"));
        assert_eq!(mail.subject, "Fresh DH001");
        assert!(mail.html.as_deref().unwrap_or_default().contains("Fresh footer"), "{mail:?}");

        // Gửi thử bản nháp vừa lưu sau khi đóng băng: thư thử mang bản nháp đó.
        let draft = json!({"subject": "Next {{ code }}", "body_text": "Next {{ code }}."});
        let (status, body) = call(&fx.app, "PUT", &format!("{template}/draft"), "admin", Some(draft)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(&fx.app, "POST", &format!("{template}/test-send"), "admin", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mail = fx.mails.sent().pop().unwrap();
        assert!(mail.subject.starts_with("[Test] Next"), "{mail:?}");
    })
    .await
    .unwrap();
}
