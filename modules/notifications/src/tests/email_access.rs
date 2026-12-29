//! Email gửi tay (`POST /messages/email`, tool `send_notification_email`): permission cho địa chỉ thô, AI agent chờ
//! người duyệt — cả SQLite và Postgres. Tách từ `email.rs` (chỉ di chuyển code); dựng app bằng `email::email_fixture`.

use super::email::{MINE, email_fixture, request};

use super::*;

/// Gửi tay tới địa chỉ thô (email, số điện thoại người nhận, cc, bcc) cần thêm `notifications.send_external`, qua
/// REST và MCP như nhau; chỉ có `notifications.send` thì chỉ gửi được tới người dùng của khách (theo id). Bị từ chối
/// thì không ghi tin nào.
#[tokio::test]
async fn gui_toi_dia_chi_tho_can_permission_rieng() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let shipped = |recipient: Value, key: &str| {
            json!({"kind": SHIPPED.key(), "recipient": recipient, "params": {"code": "A"}, "dedupe_key": key})
        };
        for recipient in [json!({"email": "client@example.com"}), json!({"phone": "+84912345678"})] {
            let body = shipped(recipient, "raw");
            let (status, problem) = call(&fx.app, "POST", "/messages", "insider", Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "permission_denied", "{problem}");
        }
        let mut copies = request("copies");
        copies["attachments"] = json!([]);
        let mut raw_to = request("raw-to");
        raw_to["recipient"] = json!({"email": "client@example.com"});
        raw_to["cc"] = json!([]);
        raw_to["bcc"] = json!([]);
        raw_to["attachments"] = json!([]);
        for body in [copies, raw_to] {
            let (status, problem) =
                call(&fx.app, "POST", "/messages/email", "insider", Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        }
        let client = fx.app.mcp("insider").await.unwrap();
        for (tool, input) in [
            ("notifications.send_notification", json!({"kind": SHIPPED.key(), "email": "client@example.com", "dedupe_key": "mcp-raw"})),
            ("notifications.send_notification_email", json!({"kind": SHIPPED.key(), "user_id": Uuid::from_u128(2), "bcc": ["x@example.com"], "dedupe_key": "mcp-bcc"})),
        ] {
            let answer = client.call_tool(autoxide_testkit::tool(tool, input)).await;
            assert!(
                answer.as_ref().is_err() || answer.as_ref().unwrap().is_error == Some(true),
                "{tool}: {answer:?}"
            );
        }
        let (_, list) = call(&fx.app, "GET", "/messages", "admin", None).await;
        assert!(list["data"].as_array().unwrap().is_empty(), "{list}");
        // Tới người dùng của khách: chỉ cần `notifications.send`, REST và MCP.
        let body = shipped(json!({"user_id": Uuid::from_u128(2)}), "user");
        let (status, outcome) = call(&fx.app, "POST", "/messages", "insider", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let mut plain = request("plain");
        for field in ["cc", "bcc", "attachments"] {
            plain[field] = json!([]);
        }
        let (status, outcome) = call(&fx.app, "POST", "/messages/email", "insider", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        let input = json!({"kind": SHIPPED.key(), "user_id": Uuid::from_u128(2), "dedupe_key": "mcp-user"});
        let answer = client
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        // Người có `notifications.send_external` gửi được tới địa chỉ thô.
        let body = shipped(json!({"email": "client@example.com"}), "raw");
        let (status, outcome) = call(&fx.app, "POST", "/messages", "sender", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
    })
    .await
    .unwrap();
}

/// Gửi lại tin gửi tay tới địa chỉ thô (người nhận thô hay cc / bcc) cần `notifications.send_external` như lúc gửi:
/// người chỉ có `notifications.send` bị từ chối qua REST và MCP, tin giữ nguyên `failed`; tin tới người dùng thì được.
#[tokio::test]
async fn gui_lai_toi_dia_chi_tho_can_permission_rieng() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let id_of = |outcome: &Value| outcome["data"]["message_ids"][0].as_str().unwrap().to_owned();
        let body = json!({"kind": SHIPPED.key(), "recipient": {"email": "client@example.com"}, "params": {"code": "A"}, "dedupe_key": "r-raw"});
        let (status, raw) = call(&fx.app, "POST", "/messages", "sender", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        let mut copies = request("r-copies");
        copies["attachments"] = json!([]);
        let (status, copies) = call(&fx.app, "POST", "/messages/email", "sender", Some(copies)).await;
        assert_eq!(status, StatusCode::OK, "{copies}");
        let mut plain = request("r-plain");
        for field in ["cc", "bcc", "attachments"] {
            plain[field] = json!([]);
        }
        let (status, plain) = call(&fx.app, "POST", "/messages/email", "insider", Some(plain)).await;
        assert_eq!(status, StatusCode::OK, "{plain}");
        // Lần gửi đầu chạy xong (job kết thúc) rồi mới đánh `failed`, như tin hỏng thật.
        run_jobs(&fx.app).await;
        let transaction = fx.app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::Message>()
            .set(crate::entity::Message::STATUS, "failed".to_owned())
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let client = fx.app.mcp("insider").await.unwrap();
        for id in [id_of(&raw), id_of(&copies)] {
            let (status, problem) =
                call(&fx.app, "POST", &format!("/messages/{id}/retry"), "insider", None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "permission_denied", "{problem}");
            let answer = client
                .call_tool(autoxide_testkit::tool("notifications.retry_message", json!({"id": id})))
                .await;
            assert!(
                answer.as_ref().is_err() || answer.as_ref().unwrap().is_error == Some(true),
                "{answer:?}"
            );
        }
        let rows = fx
            .app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::Message>()
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.status == "failed"), "{rows:?}");

        // Tin tới người dùng của khách: chỉ cần `notifications.send`; người có quyền riêng gửi lại được tin thô.
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{}/retry", id_of(&plain)), "insider", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
        let (status, retried) =
            call(&fx.app, "POST", &format!("/messages/{}/retry", id_of(&raw)), "sender", None).await;
        assert_eq!(status, StatusCode::OK, "{retried}");
    })
    .await
    .unwrap();
}

/// AI agent: REST chờ người duyệt (202, không gửi); tool MCP từ chối `approval_required`.
#[tokio::test]
async fn agent_phai_cho_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let answer = fx
            .app
            .post("/api/v1/notifications/messages/email")
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(request("agent-1"))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        let agent = fx.app.mcp("robot").await.unwrap();
        let input = json!({"kind": SHIPPED.key(), "email": "a@example.com", "bcc": ["b@example.com"], "dedupe_key": "agent-2"});
        let refused = agent
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "approval_required");
        agent.cancel().await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());

        // Người (không phải agent) gọi tool: gửi như REST.
        let admin = fx.app.mcp("admin").await.unwrap();
        let input = json!({"kind": SHIPPED.key(), "email": "a@example.com", "bcc": ["b@example.com"], "attachments": [MINE], "dedupe_key": "mcp-1"});
        let sent = admin
            .call_tool(autoxide_testkit::tool("notifications.send_notification_email", input))
            .await
            .unwrap();
        let sent = sent.structured_content.unwrap();
        assert_eq!(sent["data"]["message_ids"].as_array().unwrap().len(), 1, "{sent}");
        admin.cancel().await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].bcc, ["b@example.com"]);
        assert_eq!(mails[0].attachments, [MINE]);
    })
    .await
    .unwrap();
}

/// Agent xin duyệt, người duyệt, agent gửi lại đúng yêu cầu kèm `Autoxide-Approval`: thư đi thật.
#[tokio::test]
async fn duyet_roi_gui_lai_thi_gui_that() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let key = Uuid::now_v7().to_string();
        let send = |approval: Option<String>| {
            let mut request = fx
                .app
                .post("/api/v1/notifications/messages/email")
                .token("robot")
                .header("Idempotency-Key", &key)
                .json(request("approved-1"));
            if let Some(id) = approval {
                request = request.header("Autoxide-Approval", &id);
            }
            request.send()
        };
        let asked = send(None).await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let approve = fx
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(approve.status_code(), StatusCode::OK, "{}", approve.text());
        let done = send(Some(id)).await.unwrap();
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].bcc, ["secret@example.com"]);
        // File đọc bằng quyền của agent (người gọi thật), không phải của người duyệt.
        assert_eq!(mails[0].on_behalf_of.as_ref().map(|s| s.user_id()), Some(Uuid::from_u128(9)));
    })
    .await
    .unwrap();
}

/// Người duyệt không có `notifications.send_external` thì không tự gửi thư tới địa chỉ thô được: duyệt cho agent cũng không.
#[tokio::test]
async fn nguoi_thieu_send_external_duyet_thi_thu_khong_di() {
    TestDatabase::run(async |test| {
        let fx = email_fixture(test).await;
        let mut body = request("outside");
        body["recipient"] = json!({"email": "stranger@example.com"});
        body["attachments"] = json!([]);
        let key = Uuid::now_v7().to_string();
        let send = |who: &'static str, approval: Option<String>| {
            let key = if who == "robot" { key.clone() } else { Uuid::now_v7().to_string() };
            let mut request = fx
                .app
                .post("/api/v1/notifications/messages/email")
                .token(who)
                .header("Idempotency-Key", &key)
                .json(body.clone());
            if let Some(id) = approval {
                request = request.header("Autoxide-Approval", &id);
            }
            request.send()
        };
        let asked = send("robot", None).await.unwrap();
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(send("insider", None).await.unwrap().status_code(), StatusCode::FORBIDDEN);
        let approve = format!("/api/v1/kernel/approvals/{id}/approve");
        let approved = fx.app.post(&approve).token("insider").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        let refused = send("robot", Some(id)).await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(refused.json()["code"], "kernel.approval_beyond_approver");
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent().is_empty());
        // Xin lại cùng `Idempotency-Key`: là một yêu cầu mới, không phải câu từ chối vừa rồi.
        let again = send("robot", None).await.unwrap();
        assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
    })
    .await
    .unwrap();
}
