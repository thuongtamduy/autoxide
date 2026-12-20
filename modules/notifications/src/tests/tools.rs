//! Tool MCP so với REST cùng việc, cả SQLite và Postgres: cùng kết quả (`data`, `pagination`), cùng lỗi, cùng
//! permission — tool không làm được điều REST cùng permission không làm được.

use autoxide_testkit::mcp::McpClient;

use super::*;

/// Kết quả (`structuredContent`) của một lần gọi tool thành công.
async fn ok(client: &McpClient, name: &str, arguments: Value) -> Value {
    let answer = client.call_tool(autoxide_testkit::tool(name, arguments)).await.unwrap();
    assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
    answer.structured_content.clone().unwrap_or_else(|| panic!("{name}: {answer:?}"))
}

/// Mã lỗi của một lần gọi tool thất bại (`unknown` khi tool bị ẩn với người gọi).
async fn failed(client: &McpClient, name: &str, arguments: Value) -> String {
    match client.call_tool(autoxide_testkit::tool(name, arguments)).await {
        Ok(answer) => {
            assert_eq!(answer.is_error, Some(true), "{name}: {answer:?}");
            let content = answer.structured_content.unwrap_or_default();
            content["code"].as_str().unwrap_or("unknown").to_owned()
        }
        Err(_) => "unknown".to_owned(),
    }
}

#[tokio::test]
async fn tool_cua_chinh_minh_giong_rest() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let alice = fx.app.mcp("alice").await.unwrap();

        let (_, rest) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        let mcp = ok(&alice, "notifications.count_my_unread_notifications", json!({})).await;
        assert_eq!(mcp["data"], rest["data"]);
        assert_eq!(mcp["data"]["unread"], 1);

        // Tuỳ chọn: cùng thân, cùng kết quả; danh sách cùng trang.
        let change = json!({"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]});
        let saved = ok(&alice, "notifications.set_my_notification_preferences", change.clone()).await;
        let (_, rest) = call(&fx.app, "PUT", "/me/preferences", "alice", Some(change)).await;
        assert_eq!(saved["data"], rest["data"]);
        let locked = json!({"items": [{"target": "kind:shop.new_sign_in", "channel": "email", "enabled": false}]});
        let code = failed(&alice, "notifications.set_my_notification_preferences", locked).await;
        assert_eq!(code, "notifications.preference_locked");
        let (_, rest) = call(&fx.app, "GET", "/me/preferences?limit=2", "alice", None).await;
        let page = ok(&alice, "notifications.list_my_notification_preferences", json!({"limit": 2})).await;
        assert_eq!(page["data"], rest["data"]);
        assert_eq!(page["pagination"], rest["pagination"]);
        let cursor = rest["pagination"]["next_cursor"].as_str().unwrap();
        let (_, rest) = call(&fx.app, "GET", &format!("/me/preferences?limit=2&cursor={cursor}"), "alice", None).await;
        let page = ok(&alice, "notifications.list_my_notification_preferences", json!({"limit": 2, "cursor": cursor})).await;
        assert_eq!(page["data"], rest["data"]);

        // Thiết bị: thêm qua MCP thấy qua REST; gỡ qua MCP; gỡ lần nữa cùng lỗi với REST.
        let device = json!({"platform": "ios", "token": "apns-mcp", "app_id": "com.example.shop"});
        let added = ok(&alice, "notifications.add_my_device_token", device.clone()).await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();
        assert!(!added.to_string().contains("apns-mcp"), "{added}");
        let (_, again) = call(&fx.app, "POST", "/me/device-tokens", "alice", Some(device)).await;
        assert_eq!(again["data"]["id"], id.as_str());
        let removed = ok(&alice, "notifications.remove_my_device_token", json!({"id": id})).await;
        assert_eq!(removed["data"]["deleted"], id.as_str());
        let code = failed(&alice, "notifications.remove_my_device_token", json!({"id": id})).await;
        let (status, problem) = call(&fx.app, "DELETE", &format!("/me/device-tokens/{id}"), "alice", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(code, problem["code"].as_str().unwrap());

        // Trình duyệt: như thiết bị; khoá công khai như REST.
        let subscription = json!({"endpoint": "https://fcm.googleapis.com/send/mcp", "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let added = ok(&alice, "notifications.add_my_push_subscription", subscription.clone()).await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();
        let (_, again) = call(&fx.app, "POST", "/me/push-subscriptions", "alice", Some(subscription)).await;
        assert_eq!(again["data"], added["data"]);
        let bad = json!({"endpoint": "https://127.0.0.1/x", "keys": {"p256dh": "B".repeat(87), "auth": "a".repeat(22)}});
        let code = failed(&alice, "notifications.add_my_push_subscription", bad).await;
        assert_eq!(code, "notifications.push_subscription_invalid");
        ok(&alice, "notifications.remove_my_push_subscription", json!({"id": id})).await;
        let code = failed(&alice, "notifications.remove_my_push_subscription", json!({"id": id})).await;
        assert_eq!(code, "notifications.push_subscription_not_found");
        let (_, rest) = call(&fx.app, "GET", "/public/web-push-key", "alice", None).await;
        let key = ok(&alice, "notifications.get_web_push_key", json!({})).await;
        assert_eq!(key["data"], rest["data"]);

        // Người khác không gỡ được thiết bị của alice qua MCP.
        let device = json!({"platform": "android", "token": "fcm-alice", "app_id": "com.example.shop"});
        let added = ok(&alice, "notifications.add_my_device_token", device).await;
        let admin = fx.app.mcp("admin").await.unwrap();
        let id = added["data"]["id"].as_str().unwrap();
        let code = failed(&admin, "notifications.remove_my_device_token", json!({"id": id})).await;
        assert_eq!(code, "notifications.device_token_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_quan_tri_giong_rest() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let admin = fx.app.mcp("admin").await.unwrap();
        let alice = fx.app.mcp("alice").await.unwrap();

        // Một tin của nhật ký gửi.
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "t-2")).await.unwrap();
        let id = outcome.message_ids[0];
        let (_, rest) = call(&fx.app, "GET", &format!("/messages/{id}"), "admin", None).await;
        let mcp = ok(&admin, "notifications.get_notification_message", json!({"id": id})).await;
        assert_eq!(mcp["data"], rest["data"]);
        assert_eq!(
            failed(&alice, "notifications.get_notification_message", json!({"id": id})).await,
            "unknown"
        );
        let missing = json!({"id": Uuid::now_v7()});
        assert_eq!(
            failed(&admin, "notifications.get_notification_message", missing).await,
            "notifications.message_not_found"
        );

        // Mẫu: bản nháp, gửi thử, phiên bản, bỏ nháp.
        let path = "/templates/shop.order_shipped/email/en";
        let target = json!({"kind": "shop.order_shipped", "channel": "email", "locale": "en"});
        let draft =
            json!({"subject": "Shipped {{ code }}", "body_text": "Order {{ code }} shipped."});
        let (status, body) =
            call(&fx.app, "PUT", &format!("{path}/draft"), "admin", Some(draft)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, rest) = call(&fx.app, "GET", &format!("{path}/draft"), "admin", None).await;
        let mcp = ok(&admin, "notifications.get_notification_template_draft", target.clone()).await;
        assert_eq!(mcp["data"], rest["data"]);
        assert_eq!(
            failed(&alice, "notifications.get_notification_template_draft", target.clone()).await,
            "unknown"
        );
        let sent =
            ok(&admin, "notifications.test_send_notification_template", target.clone()).await;
        let (_, rest) =
            call(&fx.app, "POST", &format!("{path}/test-send"), "admin", Some(json!({}))).await;
        assert_eq!(sent["data"], rest["data"]);
        assert_eq!(fx.mails.sent().len(), 2);
        assert!(fx.mails.sent().iter().all(|mail| mail.to == "admin@example.com"));
        let (status, body) = call(&fx.app, "POST", &format!("{path}/publish"), "admin", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut versions = target.clone();
        versions["limit"] = json!(1);
        let (_, rest) =
            call(&fx.app, "GET", &format!("{path}/versions?limit=1"), "admin", None).await;
        let mcp = ok(&admin, "notifications.list_notification_template_versions", versions).await;
        assert_eq!(mcp["data"], rest["data"]);
        assert_eq!(mcp["pagination"], rest["pagination"]);
        let draft = json!({"subject": "Next {{ code }}", "body_text": "Order {{ code }}."});
        call(&fx.app, "PUT", &format!("{path}/draft"), "admin", Some(draft)).await;
        let deleted =
            ok(&admin, "notifications.delete_notification_template_draft", target.clone()).await;
        assert_eq!(deleted["data"]["deleted"], true);
        let (status, _) = call(&fx.app, "GET", &format!("{path}/draft"), "admin", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            failed(&admin, "notifications.delete_notification_template_draft", target).await,
            "notifications.template_draft_not_found"
        );

        // Thương hiệu: đổi qua MCP, xem qua MCP và REST như nhau; không có quyền thì bị từ chối như REST.
        let branding = json!({"brand_name": "Shop M", "primary_color": "#AA0000"});
        let set = ok(&admin, "notifications.set_notification_branding", branding).await;
        assert_eq!(set["data"]["primary_color"], "#aa0000");
        let (_, rest) = call(&fx.app, "GET", "/branding", "admin", None).await;
        let mcp = ok(&admin, "notifications.get_notification_branding", json!({})).await;
        assert_eq!(mcp["data"], rest["data"]);
        assert_eq!(mcp["data"], set["data"]);
        let (status, _) = call(&fx.app, "GET", "/branding", "alice", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Không có quyền: tool không hiện trong danh sách, gọi thẳng thì bị từ chối.
        let name = "notifications.get_notification_branding";
        assert!(!alice.list_all_tools().await.unwrap().iter().any(|tool| tool.name == name));
        assert!(admin.list_all_tools().await.unwrap().iter().any(|tool| tool.name == name));
        assert_ne!(failed(&alice, "notifications.get_notification_branding", json!({})).await, "");

        // Thông báo của nền tảng.
        let staff = fx.app.mcp("staff").await.unwrap();
        let notice =
            json!({"category": "transactional", "title": "Maintenance", "body": "Sunday."});
        let queued = ok(&staff, "notifications.send_platform_notice", notice.clone()).await;
        assert!(queued["data"]["notice_id"].is_string(), "{queued}");
        assert_eq!(failed(&alice, "notifications.send_platform_notice", notice).await, "unknown");
        run_jobs(&fx.app).await;
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert!(inbox.to_string().contains("Maintenance"), "{inbox}");
    })
    .await
    .unwrap();
}
