//! Tính năng nâng cao: xoay secret có thời gian chồng, tự tạm dừng endpoint hỏng lâu, chi tiết lần gửi kèm thân phản
//! hồi, gửi thử, gửi lại hàng loạt lần hỏng — qua service, REST và MCP.

use autoxide_testkit::tool;

use super::*;
use crate::delivery::{MAX_ATTEMPTS, MAX_RESPONSE_BODY};

/// Endpoint của cả khách tới `url`, nhận mọi event.
async fn endpoint(setup: &Setup, url: String) -> crate::service::CreatedEndpoint {
    let input = NewEndpoint {
        org_id: None,
        url,
        description: String::new(),
        events: vec!["*".to_owned()],
        headers: Default::default(),
    };
    setup.service.create(&setup.tenant, &admin(), input).await.unwrap()
}

/// Dòng endpoint `id`, đọc thẳng bảng.
async fn endpoint_row(database: &Database, id: Uuid) -> EndpointRow {
    all_tenants(database)
        .read()
        .find::<EndpointRow>()
        .filter(EndpointRow::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

/// Ghi thẳng một cột thời gian của endpoint `id` (giả thời gian đã trôi).
async fn set_endpoint_time(
    database: &Database,
    id: Uuid,
    column: autoxide_kernel::db::Col<EndpointRow, Option<Timestamp>>,
    value: Option<Timestamp>,
) {
    let transaction = all_tenants(database).begin_write().await.unwrap();
    transaction
        .update::<EndpointRow>()
        .set(column, value)
        .filter(EndpointRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Phát một event, chạy job gửi lần gửi mới nhất ở lần thử `attempt`; trả header chữ ký bên nhận thấy (nếu có).
async fn send_one(setup: &Setup, receiver: &Receiver, attempt: i32) -> Option<String> {
    let before = receiver.requests.lock().unwrap().len();
    setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
    let newest = deliveries(&setup.database).await.into_iter().max_by_key(|row| row.id).unwrap();
    let _ = setup.sender.run(&job(&setup.database, newest.id, attempt)).await;
    let requests = receiver.requests.lock().unwrap();
    (requests.len() > before).then(|| requests[requests.len() - 1].0["webhook-signature"].clone())
}

#[tokio::test]
async fn xoay_secret_co_thoi_gian_chong() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let created = endpoint(&setup, url).await;
        let id = created.endpoint.id;
        let old = created.secret;

        // Quá 72 giờ: từ chối, secret không đổi.
        let error = setup.service.rotate_secret(&setup.tenant, &admin(), id, 73).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "keep_previous_hours");
        assert!(endpoint_row(&setup.database, id).await.previous_secret.is_none());

        // Giữ secret cũ 24 giờ: hai chữ ký, mới trước, cũ sau; secret cũ lưu đã mã hoá.
        let new = setup.service.rotate_secret(&setup.tenant, &admin(), id, 24).await.unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert!(row.previous_secret.as_deref().unwrap().starts_with("sealed:v1:"));
        assert!(row.previous_secret_expires_at.unwrap() > Timestamp::now());
        let header = send_one(&setup, &receiver, 1).await.unwrap();
        let (headers, body) = receiver.requests.lock().unwrap().last().cloned().unwrap();
        let timestamp: i64 = headers["webhook-timestamp"].parse().unwrap();
        let message = headers["webhook-id"].as_str();
        let expected = [
            crate::signature::sign(&new, message, timestamp, &body).unwrap(),
            crate::signature::sign(&old, message, timestamp, &body).unwrap(),
        ]
        .join(" ");
        assert_eq!(header, expected);

        // Hết thời gian chồng: chỉ còn chữ ký mới; lịch dọn xoá secret cũ khỏi database.
        let past = Some(Timestamp::now() - Duration::from_mins(1));
        set_endpoint_time(&setup.database, id, EndpointRow::PREVIOUS_SECRET_EXPIRES_AT, past).await;
        let header = send_one(&setup, &receiver, 1).await.unwrap();
        assert!(!header.contains(' '), "{header}");
        let manifest = crate::module().manifest();
        let cleanup = JobContext::for_database(
            setup.database.clone(),
            crate::delivery::CLEANUP_KIND,
            json!({}),
            1,
        )
        .declared_by(&manifest);
        crate::cleanup::Cleanup { keep_attempts_days: 30, keep_bodies_days: 7 }
            .run(&cleanup)
            .await
            .unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert_eq!((row.previous_secret, row.previous_secret_expires_at), (None, None));

        // Xoay ngay (0 giờ, secret bị lộ): secret cũ thôi ký ngay.
        setup.service.rotate_secret(&setup.tenant, &admin(), id, 24).await.unwrap();
        let newest = setup.service.rotate_secret(&setup.tenant, &admin(), id, 0).await.unwrap();
        assert!(endpoint_row(&setup.database, id).await.previous_secret.is_none());
        let header = send_one(&setup, &receiver, 1).await.unwrap();
        let (headers, body) = receiver.requests.lock().unwrap().last().cloned().unwrap();
        let timestamp: i64 = headers["webhook-timestamp"].parse().unwrap();
        assert_eq!(
            header,
            crate::signature::sign(&newest, &headers["webhook-id"], timestamp, &body).unwrap()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn endpoint_hong_lien_tuc_tu_tam_dung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let id = endpoint(&setup, url).await.endpoint.id;

        // Lần hỏng chưa phải lần cuối: chưa đánh dấu. Lần hỏng hẳn: đánh dấu bắt đầu hỏng.
        receiver.answers.lock().unwrap().extend([500, 500]);
        send_one(&setup, &receiver, 1).await.unwrap();
        assert!(endpoint_row(&setup.database, id).await.failing_since.is_none());
        send_one(&setup, &receiver, MAX_ATTEMPTS).await.unwrap();
        let since = endpoint_row(&setup.database, id).await.failing_since.unwrap();
        // Một lần thành công: hết đánh dấu.
        send_one(&setup, &receiver, 1).await.unwrap();
        assert!(endpoint_row(&setup.database, id).await.failing_since.is_none());

        // Hỏng từ 4 ngày trước: chưa tạm dừng.
        let four = Some(Timestamp::now() - Duration::from_hours(24 * 4));
        set_endpoint_time(&setup.database, id, EndpointRow::FAILING_SINCE, four).await;
        receiver.answers.lock().unwrap().push(503);
        send_one(&setup, &receiver, MAX_ATTEMPTS).await.unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert!(row.disabled_at.is_none());
        assert_eq!(row.failing_since, four, "mốc hỏng đầu tiên giữ nguyên ({since:?})");

        // Hỏng từ 6 ngày trước: lần hỏng hẳn kế tiếp tạm dừng endpoint, có event.
        let six = Some(Timestamp::now() - Duration::from_hours(24 * 6));
        set_endpoint_time(&setup.database, id, EndpointRow::FAILING_SINCE, six).await;
        receiver.answers.lock().unwrap().push(503);
        send_one(&setup, &receiver, MAX_ATTEMPTS).await.unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert!(row.disabled_at.is_some());
        assert_eq!(row.paused_reason.as_deref(), Some(crate::health::DELIVERY_FAILING));
        let paused = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.endpoint_paused'",
        )
        .await;
        assert_eq!(paused, 1);
        // Tắt rồi: event mới chỉ thành lần gửi `skipped` (không gửi, không job; gửi lại sau khi bật).
        let count = deliveries(&setup.database).await.len();
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) FROM webhooks_jobs").await;
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), count + 1);
        assert_eq!(rows.iter().filter(|row| row.status == "skipped").count(), 1);
        assert_eq!(count_rows(&setup.database, "SELECT COUNT(*) FROM webhooks_jobs").await, jobs);

        // Người bật lại: đếm lại từ đầu, không tạm dừng ngay vì chuỗi lỗi cũ.
        let on = EndpointChanges { disabled: Some(false), ..Default::default() };
        setup.service.update(&setup.tenant, &admin(), id, on, None).await.unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert_eq!((row.disabled_at, row.paused_reason, row.failing_since), (None, None, None));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_tiet_lan_gui_kem_than_phan_hoi_cat_ngan() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        endpoint(&setup, url).await;
        *receiver.reply.lock().unwrap() = r#"{"error":"unknown customer"}"#.to_owned();
        receiver.answers.lock().unwrap().push(422);
        send_one(&setup, &receiver, 1).await.unwrap();
        let row = deliveries(&setup.database).await.pop().unwrap();
        let detail = setup.service.delivery(&setup.tenant, &admin(), row.id).await.unwrap();
        assert_eq!(detail.row.response_status, Some(422));
        assert_eq!(detail.row.response_body.as_deref(), Some(r#"{"error":"unknown customer"}"#));
        let payload: Value = serde_json::from_str(&detail.row.body).unwrap();
        assert_eq!(payload["type"], DEMO_EVENT);

        // Thân rất lớn: chỉ giữ phần đầu. Thân rỗng: không có.
        *receiver.reply.lock().unwrap() = "é".repeat(MAX_RESPONSE_BODY);
        send_one(&setup, &receiver, 1).await.unwrap();
        let row = deliveries(&setup.database).await.into_iter().max_by_key(|row| row.id).unwrap();
        let kept = row.response_body.unwrap();
        assert!(kept.len() <= MAX_RESPONSE_BODY + 3, "{}", kept.len());
        assert!(kept.starts_with("éé"));
        receiver.reply.lock().unwrap().clear();
        send_one(&setup, &receiver, 1).await.unwrap();
        let row = deliveries(&setup.database).await.into_iter().max_by_key(|row| row.id).unwrap();
        assert_eq!(row.response_body, None);
        // Byte NUL (thân nhị phân): Postgres từ chối U+0000 trong `TEXT` — thay bằng `�`, lần gửi vẫn ghi được.
        *receiver.reply.lock().unwrap() = "ok\0done".to_owned();
        send_one(&setup, &receiver, 1).await.unwrap();
        let row = deliveries(&setup.database).await.into_iter().max_by_key(|row| row.id).unwrap();
        assert_eq!(
            (row.status.as_str(), row.response_body.as_deref()),
            ("succeeded", Some("ok\u{FFFD}done"))
        );

        let missing = setup.service.delivery(&setup.tenant, &admin(), Uuid::now_v7()).await;
        assert_eq!(missing.unwrap_err().code(), "webhooks.delivery_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_thu_va_gui_lai_hang_loat() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let created = endpoint(&setup, url).await;
        let id = created.endpoint.id;

        // Gửi thử: chỉ endpoint này, event `webhooks.test` có chữ ký như thường, không mang dữ liệu.
        let test_delivery = setup.service.send_test(&setup.tenant, &admin(), id).await.unwrap();
        assert_eq!(
            (test_delivery.event_name.as_str(), test_delivery.status.as_str()),
            ("webhooks.test", "pending")
        );
        setup.sender.run(&job(&setup.database, test_delivery.id, 1)).await.unwrap();
        let (headers, body) = receiver.requests.lock().unwrap().last().cloned().unwrap();
        let timestamp: i64 = headers["webhook-timestamp"].parse().unwrap();
        let signature =
            crate::signature::sign(&created.secret, &headers["webhook-id"], timestamp, &body);
        assert_eq!(headers["webhook-signature"], signature.unwrap());
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (body["type"].clone(), body["data"]["payload"]["endpoint_id"].clone()),
            (json!("webhooks.test"), json!(id))
        );

        // Ba lần gửi hỏng hẳn.
        let start = Timestamp::now() - Duration::from_mins(1);
        receiver.answers.lock().unwrap().extend([500, 500, 500]);
        for _ in 0..3 {
            send_one(&setup, &receiver, MAX_ATTEMPTS).await.unwrap();
        }
        let failed =
            |rows: &[DeliveryRow]| rows.iter().filter(|row| row.status == "failed").count();
        assert_eq!(failed(&deliveries(&setup.database).await), 3);

        // `since` ở tương lai: 422. Sau mọi lần gửi: không có gì để gửi lại.
        let future = Timestamp::now() + Duration::from_hours(1);
        let error = setup.service.recover(&setup.tenant, &admin(), id, future).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "since");
        let nothing = setup.service.recover(&setup.tenant, &admin(), id, Timestamp::now()).await;
        assert_eq!(nothing.unwrap(), crate::service::Recovered { queued: 0, more: false });

        let jobs_before =
            count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        let recovered = setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap();
        assert_eq!(recovered, crate::service::Recovered { queued: 3, more: false });
        assert_eq!(failed(&deliveries(&setup.database).await), 0);
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, jobs_before + 3);
        let events = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.deliveries_recovered'",
        )
        .await;
        assert_eq!(events, 1);
        // Gọi lại: các lần gửi đã `pending`, không xếp trùng.
        let again = setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap();
        assert_eq!(again.queued, 0);

        // Hơn một lô lần hỏng: lô đầu đủ `RECOVER_BATCH`, `more` báo còn.
        let batch = crate::service::RECOVER_BATCH;
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        for _ in 0..=batch {
            let row = DeliveryRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(setup.tenant.id()),
                endpoint_id: id,
                event_id: Uuid::now_v7(),
                event_name: DEMO_EVENT.to_owned(),
                body: "{}".to_owned(),
                status: "failed".to_owned(),
                attempts: MAX_ATTEMPTS,
                response_status: Some(500),
                last_error: None,
                response_body: None,
                created_at: Timestamp::now(),
                last_attempt_at: None,
                delivered_at: None,
                retry_from: None,
                body_kept_since: None,
                event_org_id: None,
                endpoint_version: None,
            };
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let first = setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap();
        assert_eq!((first.queued as usize, first.more), (batch, true));
        let rest = setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap();
        assert_eq!((rest.queued, rest.more), (1, false));

        // Endpoint tắt: gửi thử và gửi lại hàng loạt đều bị từ chối (409).
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        setup.service.update(&setup.tenant, &admin(), id, off, None).await.unwrap();
        let refused = setup.service.send_test(&setup.tenant, &admin(), id).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.endpoint_disabled");
        let refused = setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.endpoint_disabled");
    })
    .await
    .unwrap();
}

/// Endpoint mới qua REST và tool MCP: chi tiết lần gửi, gửi thử, gửi lại hàng loạt, xoay secret có thời gian chồng;
/// người không có permission bị chặn.
#[tokio::test]
async fn rest_va_mcp_cua_tinh_nang_nang_cao() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .user("nobody", 2, &[])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED);
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();

        // Gửi thử → 202 + lần gửi; xem chi tiết lần gửi đó.
        let path = format!("/api/v1/webhooks/{id}/test");
        let answer = app.post(&path).token("nobody").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
        let answer = app.post(&path).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        let delivery = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(answer.json()["data"]["event_name"], "webhooks.test");
        let answer = app
            .get(&format!("/api/v1/webhooks/deliveries/{delivery}"))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let detail = answer.json()["data"].clone();
        assert_eq!(detail["payload"]["type"], "webhooks.test");
        assert!(detail["response_body"].is_null());

        // Gửi lại hàng loạt: chưa có lần hỏng nào.
        let path = format!("/api/v1/webhooks/{id}/recover");
        let since = json!({"since": "2026-01-01T00:00:00Z"});
        let answer = app.post(&path).token("admin").json(since.clone()).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        assert_eq!(answer.json()["data"], json!({"queued": 0, "more": false}));
        let answer = app.post(&path).token("admin").json(json!({})).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        // Xoay secret: không thân (thôi ngay) và có `keep_previous_hours`; quá 72 → 422.
        let path = format!("/api/v1/webhooks/{id}/secret");
        let answer = app
            .post(&path)
            .token("admin")
            .json(json!({"keep_previous_hours": 24}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.json()["data"]["secret"].as_str().unwrap().starts_with("whsec_"));
        let answer = app
            .post(&path)
            .token("admin")
            .json(json!({"keep_previous_hours": 73}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let answer = app.post(&path).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);

        // Tool MCP: cùng service, cùng kết quả.
        let mcp = app.mcp("admin").await.unwrap();
        let listed = mcp
            .call_tool(tool("webhooks.list_endpoints", json!({"status": "active"})))
            .await
            .unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], json!(id));
        assert!(listed["data"][0].get("secret").is_none());
        let sent = mcp.call_tool(tool("webhooks.send_test", json!({"id": id}))).await.unwrap();
        let sent = sent.structured_content.unwrap();
        assert_eq!(sent["data"]["event_name"], "webhooks.test", "{sent}");
        let got = mcp
            .call_tool(tool("webhooks.get_delivery", json!({"id": sent["data"]["id"]})))
            .await
            .unwrap();
        assert_eq!(got.structured_content.unwrap()["data"]["payload"]["type"], "webhooks.test");
        let recovered = mcp
            .call_tool(tool(
                "webhooks.recover_deliveries",
                json!({"id": id, "since": "2026-01-01T00:00:00Z"}),
            ))
            .await
            .unwrap();
        assert_eq!(
            recovered.structured_content.unwrap()["data"],
            json!({"queued": 0, "more": false})
        );
    })
    .await
    .unwrap();
}

/// Bản đọc trước khi gửi đã cũ (một lần gửi song song vừa thành công xoá `failing_since`): lần hỏng hẳn đến sau không
/// tạm dừng endpoint — điều kiện kiểm lại trong câu `UPDATE`.
#[tokio::test]
async fn ban_doc_cu_khong_tam_dung_nham() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let id = endpoint(&setup, "https://example.com/h".to_owned()).await.endpoint.id;
        let six = Some(Timestamp::now() - Duration::from_hours(24 * 6));
        set_endpoint_time(&setup.database, id, EndpointRow::FAILING_SINCE, six).await;
        let stale =
            crate::service::Endpoint::from_row(endpoint_row(&setup.database, id).await).unwrap();
        set_endpoint_time(&setup.database, id, EndpointRow::FAILING_SINCE, None).await;
        let outbox = Outbox::standalone("webhooks", crate::events::all());
        crate::health::failed(&outbox, setup.settings.as_ref(), &setup.tenant, &stale)
            .await
            .unwrap();
        assert!(endpoint_row(&setup.database, id).await.disabled_at.is_none());
        // Database vẫn hỏng từ 6 ngày trước: tạm dừng.
        set_endpoint_time(&setup.database, id, EndpointRow::FAILING_SINCE, six).await;
        crate::health::failed(&outbox, setup.settings.as_ref(), &setup.tenant, &stale)
            .await
            .unwrap();
        assert!(endpoint_row(&setup.database, id).await.disabled_at.is_some());
    })
    .await
    .unwrap();
}

/// Nhiều lời gọi `recover` cùng lúc: mỗi lần gửi hỏng được xếp lại đúng một lần (một job), trên cả hai database.
#[tokio::test]
async fn gui_lai_hang_loat_dong_thoi_khong_trung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let id = endpoint(&setup, "https://example.com/h".to_owned()).await.endpoint.id;
        let start = Timestamp::now() - Duration::from_mins(1);
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        for _ in 0..30 {
            let row = DeliveryRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(setup.tenant.id()),
                endpoint_id: id,
                event_id: Uuid::now_v7(),
                event_name: DEMO_EVENT.to_owned(),
                body: "{}".to_owned(),
                status: "failed".to_owned(),
                attempts: MAX_ATTEMPTS,
                response_status: Some(500),
                last_error: None,
                response_body: None,
                created_at: Timestamp::now(),
                last_attempt_at: None,
                delivered_at: None,
                retry_from: None,
                body_kept_since: None,
                event_org_id: None,
                endpoint_version: None,
            };
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let jobs_before =
            count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        let service = setup.service.clone();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (service, tenant) = (service.clone(), setup.tenant.clone());
                tokio::spawn(async move { service.recover(&tenant, &admin(), id, start).await })
            })
            .collect();
        let mut queued = 0;
        for handle in handles {
            // Postgres: lời gọi đụng độ ghi có thể bị từ chối (gọi lại được); không bao giờ xếp trùng.
            if let Ok(recovered) = handle.await.unwrap() {
                queued += recovered.queued;
            }
        }
        // Lời gọi bị từ chối thì phần còn lại vẫn xếp được bằng một lời gọi nữa.
        queued += setup.service.recover(&setup.tenant, &admin(), id, start).await.unwrap().queued;
        assert_eq!(queued, 30);
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, jobs_before + 30);
    })
    .await
    .unwrap();
}
