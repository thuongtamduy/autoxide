//! Hộp thư qua REST và MCP, cả SQLite và Postgres: lý do nhận (suy ra và do bên gửi nêu), bộ lọc,
//! xong / lưu, bộ lọc lưu được bằng saved view của kernel, job dọn tin đã xong sau 90 ngày (tin đã lưu được giữ), và
//! không ai đọc hay sửa được tin của người khác.

use super::*;
use crate::api::Reason;
use crate::entity::Inbox;

/// Gửi cho alice ba tin: giao dịch (lý do `activity`), bảo mật (`security`), giao việc (`assigned`, bên gửi nêu).
async fn three_for_alice(fx: &Fixture) {
    for notification in [
        to_alice(&SHIPPED, "order-1"),
        to_alice(&SIGN_IN, "sign-in-1"),
        to_alice(&SHIPPED, "task-1").reason(Reason::Assigned),
    ] {
        fx.notifier.notify(DEFAULT_TENANT, notification).await.unwrap();
    }
    run_jobs(&fx.app).await;
}

fn reasons(page: &Value) -> Vec<String> {
    let mut found: Vec<String> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["reason"].as_str().unwrap().to_owned())
        .collect();
    found.sort();
    found
}

#[tokio::test]
async fn hop_thu_co_ly_do_loc_xong_va_luu() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        three_for_alice(&fx).await;

        let (status, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(reasons(&inbox), ["activity", "assigned", "security"]);
        assert_eq!(inbox["data"][0]["done"], false);
        assert_eq!(inbox["data"][0]["saved"], false);

        let (_, security) = call(&fx.app, "GET", "/me/inbox?reason=security", "alice", None).await;
        assert_eq!(reasons(&security), ["security"]);
        let (_, by_category) =
            call(&fx.app, "GET", "/me/inbox?category=transactional", "alice", None).await;
        assert_eq!(reasons(&by_category), ["activity", "assigned"]);
        let (_, by_kind) =
            call(&fx.app, "GET", "/me/inbox?kind=shop.new_sign_in", "alice", None).await;
        assert_eq!(reasons(&by_kind), ["security"]);
        // Mọi lỗi của bộ lọc báo một lần.
        let (status, problem) =
            call(&fx.app, "GET", "/me/inbox?state=archived&reason=spam&category=x", "alice", None)
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"].as_array().unwrap().len(), 3, "{problem}");

        // Người khác không thấy, không sửa được tin của alice.
        let (_, theirs) = call(&fx.app, "GET", "/me/inbox?state=all", "admin", None).await;
        assert_eq!(theirs["data"].as_array().unwrap().len(), 0, "{theirs}");
        let task = security_or(&inbox, "assigned");
        let (status, _) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{task}"),
            "admin",
            Some(json!({"done": true})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Xong: rời hộp thư chính, đã đọc, không còn tính chưa đọc; gọi lại không dời `done_at`.
        let (status, done) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{task}"),
            "alice",
            Some(json!({"done": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["data"]["done"], true);
        assert!(done["data"]["read_at"].is_string());
        let done_at = done["data"]["done_at"].clone();
        assert!(done_at.is_string());
        let (_, again) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{task}"),
            "alice",
            Some(json!({"done": true})),
        )
        .await;
        assert_eq!(again["data"]["done_at"], done_at);
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(reasons(&inbox), ["activity", "security"]);
        let (_, done_list) = call(&fx.app, "GET", "/me/inbox?state=done", "alice", None).await;
        assert_eq!(reasons(&done_list), ["assigned"]);
        let (_, count) = call(&fx.app, "GET", "/me/inbox/unread-count", "alice", None).await;
        assert_eq!(count["data"]["unread"], 2);

        // Lưu và bỏ xong.
        let (status, saved) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{task}"),
            "alice",
            Some(json!({"saved": true, "done": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"]["saved"], true);
        assert_eq!(saved["data"]["done"], false);
        assert!(saved["data"]["done_at"].is_null());
        let (_, saved_list) = call(&fx.app, "GET", "/me/inbox?state=saved", "alice", None).await;
        assert_eq!(reasons(&saved_list), ["assigned"]);
        let (_, all) = call(&fx.app, "GET", "/me/inbox?state=all", "alice", None).await;
        assert_eq!(all["data"].as_array().unwrap().len(), 3);

        // Không gửi trường nào; tin không có.
        let (status, _) =
            call(&fx.app, "PATCH", &format!("/me/inbox/{task}"), "alice", Some(json!({}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = call(
            &fx.app,
            "PATCH",
            &format!("/me/inbox/{}", Uuid::now_v7()),
            "alice",
            Some(json!({"saved": true})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// ID của tin đầu tiên có lý do `reason`.
fn security_or(page: &Value, reason: &str) -> String {
    page["data"].as_array().unwrap().iter().find(|row| row["reason"] == reason).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn ly_do_suy_ra_quan_tri_vien_va_gui_tay() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(
                    SHIPPED.key(),
                    Recipient::TenantAdmins,
                    json!({"code": "A"}),
                    "adm",
                ),
            )
            .await
            .unwrap();
        let (status, sent) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(
                json!({"kind": "shop.order_shipped", "recipient": {"user_id": Uuid::from_u128(2)},
                "params": {"code": "B"}, "dedupe_key": "by-hand"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sent}");
        run_jobs(&fx.app).await;
        let (_, admin) = call(&fx.app, "GET", "/me/inbox", "admin", None).await;
        assert_eq!(reasons(&admin), ["role"]);
        let (_, alice) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(reasons(&alice), ["manual"]);
        let (_, log) = call(&fx.app, "GET", "/messages?limit=200", "admin", None).await;
        assert!(
            log["data"].as_array().unwrap().iter().any(|row| row["reason"] == "manual"),
            "{log}"
        );
    })
    .await
    .unwrap();
}

fn row(created_at: Timestamp, done_at: Option<Timestamp>, saved: bool) -> Inbox {
    Inbox {
        id: Uuid::now_v7(),
        tenant_id: autoxide_kernel::db::TenantKey::new(DEFAULT_TENANT),
        user_id: Uuid::from_u128(2),
        kind: SHIPPED.key().to_owned(),
        category: "transactional".to_owned(),
        reason: "activity".to_owned(),
        title: "Shipped".to_owned(),
        body: "Your order is on its way.".to_owned(),
        link: None,
        read_at: done_at,
        done: done_at.is_some(),
        done_at,
        saved,
        created_at,
    }
}

#[tokio::test]
async fn job_don_tin_xong_sau_90_ngay_giu_tin_da_luu() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let now = Timestamp::now();
        let days = |n: i64| now - Span::from_days(n);
        let rows = [
            ("done long ago", row(days(120), Some(days(100)), false), false),
            ("done long ago, saved", row(days(120), Some(days(100)), true), true),
            ("done recently", row(days(120), Some(days(10)), false), true),
            ("not done", row(days(120), None, false), true),
            ("past inbox retention, saved", row(days(200), None, true), true),
            ("past inbox retention", row(days(200), None, false), false),
        ];
        let transaction = all_tenants(fx.app.database()).begin_write().await.unwrap();
        for (_, row, _) in &rows {
            transaction.insert(row.clone()).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        run_jobs(&fx.app).await;
        // Chạy lại vô hại.
        run_jobs(&fx.app).await;

        let left: Vec<Uuid> = all_tenants(fx.app.database())
            .read()
            .find::<Inbox>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        for (name, row, kept) in &rows {
            assert_eq!(left.contains(&row.id), *kept, "{name}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_hop_thu_dung_chung_service() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        three_for_alice(&fx).await;
        let alice = fx.app.mcp("alice").await.unwrap();
        let admin = fx.app.mcp("admin").await.unwrap();
        let call_tool =
            async |client: &autoxide_testkit::mcp::McpClient, name: &str, input: Value| {
                let result = client
                    .call_tool(autoxide_testkit::tool(&format!("notifications.{name}"), input))
                    .await
                    .unwrap();
                let text = format!("{result:?}");
                (result.is_error == Some(true), text)
            };
        let (_, listed) = call_tool(&alice, "list_my_inbox", json!({"reason": "security"})).await;
        assert!(listed.contains("New sign-in") && !listed.contains("DH001"), "{listed}");
        let (_, rest) = call(&fx.app, "GET", "/me/inbox?reason=security", "alice", None).await;
        let id = rest["data"][0]["id"].as_str().unwrap().to_owned();

        // Người khác không sửa được tin của alice qua MCP.
        let (failed, _) =
            call_tool(&admin, "update_inbox_item", json!({"id": id, "saved": true})).await;
        assert!(failed);
        let (failed, updated) =
            call_tool(&alice, "update_inbox_item", json!({"id": id, "saved": true})).await;
        assert!(!failed, "{updated}");
        let (_, saved) = call(&fx.app, "GET", "/me/inbox?state=saved", "alice", None).await;
        assert_eq!(saved["data"][0]["id"], id.as_str());
    })
    .await
    .unwrap();
}

/// (tên, người nhận, ID tin) của các event hộp thư đã ghi, theo thứ tự.
async fn inbox_events(fx: &Fixture) -> Vec<(String, String, String)> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String, String)> = all_tenants(fx.app.database())
        .read()
        .sql("SELECT name, payload FROM notifications_events WHERE name LIKE 'notifications.inbox%' ORDER BY id")
        .all()
        .await
        .unwrap();
    rows.into_iter()
        .map(|(name, payload)| {
            let payload: Value = serde_json::from_str(&payload).unwrap();
            let recipient = payload["recipient"].as_str().unwrap().to_owned();
            let id = payload["id"].as_str().unwrap_or("all").to_owned();
            (name, recipient, id)
        })
        .collect()
}

/// Tin vào hộp thư / đổi trạng thái ghi event "chỉ tới người nhận" cùng transaction (luồng SSE đẩy tới client của
/// người đó): đúng người nhận; job chạy lại, gọi lại cùng giá trị, đánh dấu đọc hết khi không còn gì thì không ghi
/// thêm; người khác sửa tin không ghi gì.
#[tokio::test]
async fn hop_thu_ghi_event_cho_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        run_jobs(&fx.app).await;
        run_jobs(&fx.app).await;
        let alice = Uuid::from_u128(2).to_string();
        let (_, inbox) = call(&fx.app, "GET", "/me/inbox", "alice", None).await;
        let item = inbox["data"][0]["id"].as_str().unwrap().to_owned();
        let received = ("notifications.inbox_received".to_owned(), alice.clone(), item.clone());
        assert_eq!(inbox_events(&fx).await, std::slice::from_ref(&received));

        let uri = format!("/me/inbox/{item}");
        let (status, _) = call(&fx.app, "PATCH", &uri, "admin", Some(json!({"saved": true}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        for _ in 0..2 {
            call(&fx.app, "POST", &format!("/me/inbox/{item}/read"), "alice", None).await;
            call(&fx.app, "PATCH", &uri, "alice", Some(json!({"saved": false, "done": false})))
                .await;
        }
        call(&fx.app, "POST", "/me/inbox/read-all", "alice", None).await;
        let updated = ("notifications.inbox_updated".to_owned(), alice.clone(), item.clone());
        assert_eq!(inbox_events(&fx).await, [received.clone(), updated.clone()]);

        // Đổi thật (lưu, bỏ đọc) thì mỗi lần một event; đọc hết khi có tin chưa đọc thì một event cho cả hộp thư.
        call(&fx.app, "PATCH", &uri, "alice", Some(json!({"saved": true}))).await;
        call(&fx.app, "PATCH", &uri, "alice", Some(json!({"read": false}))).await;
        let (status, _) = call(&fx.app, "POST", "/me/inbox/read-all", "alice", None).await;
        assert!(status.is_success());
        let all_read = ("notifications.inbox_all_read".to_owned(), alice.clone(), "all".to_owned());
        assert_eq!(
            inbox_events(&fx).await,
            [received.clone(), updated.clone(), updated.clone(), updated.clone(), all_read.clone()]
        );
        // Xong (một event); rồi bỏ đọc kèm xong trên tin đã đọc và xong: trạng thái cuối như cũ, không event.
        call(&fx.app, "PATCH", &uri, "alice", Some(json!({"done": true}))).await;
        let (status, _) =
            call(&fx.app, "PATCH", &uri, "alice", Some(json!({"read": false, "done": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            inbox_events(&fx).await,
            [received, updated.clone(), updated.clone(), updated.clone(), all_read, updated]
        );
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá: event hộp thư thời gian thực gửi cho người đó (giữ `recipient` và loại tin tới 7 ngày) bị xoá
/// cùng hộp thư; event của người khác còn nguyên.
#[tokio::test]
async fn xoa_tai_khoan_xoa_event_hop_thu_cua_nguoi_do() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "order-1")).await.unwrap();
        let to_admin = Notification::new(
            SHIPPED.key(),
            Recipient::User(Uuid::from_u128(1)),
            json!({"code": "DH002", "percent": 10}),
            "order-2",
        );
        fx.notifier.notify(DEFAULT_TENANT, to_admin).await.unwrap();
        run_jobs(&fx.app).await;
        call(&fx.app, "POST", "/me/inbox/read-all", "alice", None).await;
        let (alice, admin) = (Uuid::from_u128(2).to_string(), Uuid::from_u128(1).to_string());
        let recipients = |events: Vec<(String, String, String)>| {
            let mut found: Vec<String> = events.into_iter().map(|(_, who, _)| who).collect();
            found.sort();
            found
        };
        assert_eq!(recipients(inbox_events(&fx).await), [admin.clone(), alice.clone(), alice]);

        let tenant = fx.app.default_tenant();
        let people = [Uuid::from_u128(1), Uuid::from_u128(2)];
        assert_eq!(fx.app.people_with_data(&tenant).await.unwrap(), people);
        crate::service::NotificationsService::erase_user(&tenant, Uuid::from_u128(2))
            .await
            .unwrap();
        assert_eq!(recipients(inbox_events(&fx).await), [admin]);
        assert_eq!(fx.app.people_with_data(&tenant).await.unwrap(), people[..1]);
    })
    .await
    .unwrap();
}
