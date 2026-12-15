//! Link của thông báo, cả SQLite và Postgres: link nguy hiểm bị từ chối ở mọi cửa vào (API Rust, REST); link tương
//! đối đổi thành link đầy đủ trong email và mail tổng hợp, còn hộp thư trong ứng dụng giữ nguyên link tương đối.

use super::*;
use autoxide_kernel::unstable::db::SqlQueries as _;

fn with_link(link: &str, key: &str) -> Notification {
    to_alice(&SHIPPED, key).link(link)
}

#[tokio::test]
async fn link_nguy_hiem_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        for (index, bad) in [
            "/\\evil.com",
            "//evil.com",
            "/%5Cevil.com",
            "/%2fevil.com",
            "/%09/evil.com",
            "/a%2f..%2f%2fevil.com",
            "/x/.%09.//evil.com",
            "http://app.example.test/..//evil.com",
            "http://app.example.test//evil.com",
            "/%252f%252fevil.com",
            "/%e2%80%8b",
            "/.//evil.com",
            "/x/%2e%2e//evil.com",
            "/\u{202e}abc",
            "/%0a/evil.com",
            "javascript:alert(1)",
            "https://evil.com/x",
            "https://app.example.test/x",
            "http://shop.example/x",
            "http://app.example.test@evil.com/x",
            "/a\nb",
            "/a\u{7}b",
        ]
        .into_iter()
        .enumerate()
        {
            let error = fx
                .notifier
                .notify(DEFAULT_TENANT, with_link(bad, &format!("bad-{index}")))
                .await
                .expect_err(bad);
            assert_eq!(error.code(), "validation_failed", "{bad:?}: {error:?}");
        }
        // Qua REST: cùng luật, lỗi trỏ đúng trường `link`.
        let body = json!({
            "kind": SHIPPED.key(),
            "recipient": {"email": "x@example.com"},
            "params": {"code": "DH001"},
            "link": "/\\evil.com",
            "dedupe_key": "rest-bad",
        });
        let (status, problem) = call(&fx.app, "POST", "/messages", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "link", "{problem}");
        // Không tin nào được ghi.
        assert!(statuses(&fx.app, "bad-0").await.is_empty());
        assert!(fx.mails.sent().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_hop_le_duoc_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        for (index, good) in
            ["/orders/DH001", "http://app.example.test/orders/1", "https://shop.example/orders/1"]
                .into_iter()
                .enumerate()
        {
            fx.notifier
                .notify(DEFAULT_TENANT, with_link(good, &format!("good-{index}")))
                .await
                .unwrap_or_else(|error| panic!("{good}: {error:?}"));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_tuong_doi_thanh_link_day_du_trong_email_con_hop_thu_giu_nguyen() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier
            .notify(DEFAULT_TENANT, with_link("/orders/DH001?tab=1", "rel-1"))
            .await
            .unwrap();
        run_jobs(&fx.app).await;
        let mail = fx.mails.sent().pop().unwrap();
        assert!(mail.text.contains("http://app.example.test/orders/DH001?tab=1"), "{}", mail.text);
        let html = mail.html.unwrap();
        assert!(html.contains("href=\"http://app.example.test/orders/DH001?tab=1\""), "{html}");
        assert!(!html.contains("href=\"/orders"), "{html}");
        // Hộp thư trong ứng dụng: link tương đối (giao diện tự ghép với địa chỉ của nó).
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(inbox["data"][0]["link"], "/orders/DH001?tab=1", "{inbox}");
        // Link tuyệt đối giữ nguyên.
        fx.notifier
            .notify(DEFAULT_TENANT, with_link("https://shop.example/orders/1", "abs-1"))
            .await
            .unwrap();
        run_jobs(&fx.app).await;
        let mail = fx.mails.sent().pop().unwrap();
        assert!(mail.text.contains("https://shop.example/orders/1"), "{}", mail.text);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mail_tong_hop_co_link_day_du() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let (status, _) = call(
            &fx.app,
            "PUT",
            "/me/delivery-settings",
            "alice",
            Some(json!({"digest": "hourly"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        fx.notifier.notify(DEFAULT_TENANT, with_link("/orders/DH002", "dg-1")).await.unwrap();
        run_jobs(&fx.app).await;
        super::schedule::make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        let summary = fx.mails.sent().pop().unwrap();
        assert!(summary.text.contains("http://app.example.test/orders/DH002"), "{}", summary.text);
    })
    .await
    .unwrap();
}

/// Chạy `UPDATE` thẳng lên bảng (mô phỏng dòng lưu bởi bản cũ, lúc luật link còn lỏng).
async fn raw_update(app: &TestApp, statement: &str, link: &str) {
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    transaction.sql(statement).bind("link", link.to_owned()).execute().await.unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn link_luu_tu_ban_cu_khong_ra_ngoai_va_khong_vao_hop_thu() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let digest = json!({"digest": "hourly"});
        call(&fx.app, "PUT", "/me/delivery-settings", "alice", Some(digest)).await;
        // Tin hợp lệ, rồi đổi link trong database thành link bản cũ từng nhận.
        fx.notifier.notify(DEFAULT_TENANT, with_link("/orders/DH001", "old-1")).await.unwrap();
        raw_update(
            &fx.app,
            "UPDATE notifications_messages SET link = :link WHERE dedupe_key = 'old-1'",
            "https://evil.com/phish",
        )
        .await;
        run_jobs(&fx.app).await;
        super::schedule::make_due(&fx.app, "notifications.digest").await;
        run_jobs(&fx.app).await;
        assert!(!fx.mails.sent().is_empty(), "phải có mail để kiểm");
        for mail in fx.mails.sent() {
            assert!(!mail.text.contains("evil.com"), "{}", mail.text);
            assert!(!mail.html.unwrap_or_default().contains("evil.com"));
        }
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(inbox["data"][0]["link"].is_null(), "{inbox}");
        // Dòng hộp thư cũ mang `/\evil.com`: đọc ra không còn link.
        raw_update(&fx.app, "UPDATE notifications_inbox SET link = :link", "/\\evil.com").await;
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert!(inbox["data"][0]["link"].is_null(), "{inbox}");
    })
    .await
    .unwrap();
}

/// Mọi cửa vào cùng một luật: tool MCP gửi thường, tool MCP gửi email, và thông báo nền tảng đều từ chối link xấu.
#[tokio::test]
async fn moi_cua_vao_tu_choi_link_xau() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let admin = fx.app.mcp("admin").await.unwrap();
        for (tool, extra) in [
            ("notifications.send_notification", json!({"email": "x@example.com"})),
            ("notifications.send_notification_email", json!({"user_id": Uuid::from_u128(2)})),
        ] {
            let mut input = json!({"kind": SHIPPED.key(), "params": {"code": "DH001"}, "link": "https://evil.com/x", "dedupe_key": format!("mcp-{tool}")});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let answer = admin.call_tool(autoxide_testkit::tool(tool, input)).await.unwrap();
            assert_eq!(answer.is_error, Some(true), "{tool}: {answer:?}");
            let body = answer.structured_content.unwrap_or_default().to_string();
            assert!(body.contains("link"), "{tool}: {body}");
        }
        admin.cancel().await.unwrap();
        let notice = json!({"category": "transactional", "title": "t", "body": "b", "link": "//evil.com"});
        let (status, problem) =
            call(&fx.app, "POST", "/platform-notices", "staff", Some(notice)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "link", "{problem}");
        assert!(fx.mails.sent().is_empty());
    })
    .await
    .unwrap();
}

/// Địa chỉ giao diện là `kernel.public_url` của khách; máy chủ không đặt `AUTOXIDE_HTTP_PUBLIC_URL` thì chỉ khách có địa
/// chỉ mới ghép được link tương đối, cả hai có thì dùng của khách, cả hai không có thì bỏ link.
#[tokio::test]
async fn dia_chi_giao_dien_theo_khach_roi_toi_may_chu() {
    TestDatabase::run(async |test| {
        // Cả hai không có: email đi, nhưng không có link cụt.
        let fx = fixture_site(test, "20", None, false, None).await;
        fx.notifier.notify(DEFAULT_TENANT, with_link("/orders/1", "none-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mail = fx.mails.sent().pop().unwrap();
        assert!(!mail.text.contains("/orders/1"), "{}", mail.text);
        // Khách đặt địa chỉ (máy chủ vẫn không có): ghép với địa chỉ của khách.
        let value = json!({"value": "http://localhost:3400"});
        let (status, body) = put_site(&fx.app, value).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        fx.notifier.notify(DEFAULT_TENANT, with_link("/orders/2", "tenant-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mail = fx.mails.sent().pop().unwrap();
        assert!(mail.text.contains("http://localhost:3400/orders/2"), "{}", mail.text);
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        // Cả hai có: dùng địa chỉ của khách.
        let fx = fixture(test).await;
        let (status, body) = put_site(&fx.app, json!({"value": "http://localhost:3400"})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        fx.notifier.notify(DEFAULT_TENANT, with_link("/orders/3", "both-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mail = fx.mails.sent().pop().unwrap();
        assert!(mail.text.contains("http://localhost:3400/orders/3"), "{}", mail.text);
        assert!(!mail.text.contains("app.example.test"), "{}", mail.text);
    })
    .await
    .unwrap();
}

async fn put_site(app: &TestApp, body: Value) -> (StatusCode, Value) {
    let answer = app
        .request(Method::PUT, "/api/v1/kernel/settings/kernel.public_url")
        .token("settings")
        .json(body)
        .send()
        .await
        .unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}
