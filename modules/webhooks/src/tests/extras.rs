//! Header tuỳ biến, lịch sử từng lần thử, ngưỡng tạm dừng theo khách, giới hạn tần suất gửi thử / gửi lại hàng loạt
//! và event mẫu — trên cả SQLite và Postgres.

use std::collections::BTreeMap;

use autoxide_kernel::pagination::PageRequest;
use autoxide_testkit::tool;

use super::*;
use crate::delivery::MAX_ATTEMPTS;
use crate::entity::AttemptRow;

const TOKEN: &str = "Bearer receiver-token-123";

fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

async fn endpoint_with(
    setup: &Setup,
    url: String,
    extra: BTreeMap<String, String>,
) -> Result<crate::service::CreatedEndpoint, autoxide_kernel::error::Error> {
    let input = NewEndpoint {
        url,
        description: String::new(),
        events: vec!["*".to_owned()],
        org_id: None,
        headers: extra,
    };
    setup.service.create(&setup.tenant, &admin(), input).await
}

async fn endpoint_row(database: &Database, id: Uuid) -> EndpointRow {
    let all = all_tenants(database);
    let row = all.read().find::<EndpointRow>().filter(EndpointRow::ID.eq(id)).one().await;
    row.unwrap().unwrap()
}

async fn attempts(database: &Database) -> Vec<AttemptRow> {
    all_tenants(database).read().find::<AttemptRow>().order_asc(AttemptRow::ID).all().await.unwrap()
}

/// Header tuỳ biến tới bên nhận; giá trị lưu đã mã hoá, không nằm trong event, API chỉ nêu tên; header hệ thống bị
/// từ chối, gom lỗi một lần; `{}` bỏ hết.
#[tokio::test]
async fn header_tuy_bien_toi_ben_nhan_khong_lo_gia_tri() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;

        let wrong = endpoint_with(
            &setup,
            url.clone(),
            headers(&[("Webhook-Signature", "x"), ("X-A", "a\nb"), ("content-type", "text/plain")]),
        )
        .await
        .unwrap_err();
        assert_eq!(wrong.code(), "validation_failed");
        let fields: Vec<&str> = wrong.fields().iter().map(|e| e.field.as_str()).collect();
        assert_eq!(fields, ["headers.webhook-signature", "headers.x-a", "headers.content-type"]);

        let created =
            endpoint_with(&setup, url, headers(&[("Authorization", TOKEN), ("X-Tenant", "acme")]))
                .await
                .unwrap();
        let id = created.endpoint.id;
        assert_eq!(created.endpoint.header_names, ["authorization", "x-tenant"]);
        let row = endpoint_row(&setup.database, id).await;
        assert_eq!(row.header_names, r#"["authorization","x-tenant"]"#);
        let sealed = row.headers.unwrap();
        assert!(sealed.starts_with("sealed:") && !sealed.contains("receiver-token"), "{sealed}");

        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let delivery = deliveries(&setup.database).await.pop().unwrap();
        setup.sender.run(&job(&setup.database, delivery.id, 1)).await.unwrap();
        let (seen, _) = receiver.requests.lock().unwrap().last().cloned().unwrap();
        assert_eq!(seen["authorization"], TOKEN);
        assert_eq!(seen["x-tenant"], "acme");
        assert!(seen["webhook-signature"].starts_with("v1,"));

        // Event (audit, webhook khác) chỉ mang tên header.
        let leaked = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE payload LIKE '%receiver-token%'",
        )
        .await;
        assert_eq!(leaked, 0);
        let named = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE payload LIKE '%x-tenant%'",
        )
        .await;
        assert_eq!(named, 1);

        // Đổi đường dẫn trên cùng máy: header giữ nguyên. Đổi sang máy khác mà không khai lại: header bị bỏ, token
        // không tới máy mới.
        let row = endpoint_row(&setup.database, id).await;
        let same_host = format!("{}/other", row.url.trim_end_matches("/hook"));
        let path = EndpointChanges { url: Some(same_host), ..Default::default() };
        let kept = setup.service.update(&setup.tenant, &admin(), id, path, None).await.unwrap();
        assert_eq!(kept.header_names, ["authorization", "x-tenant"]);
        let other = format!(
            "http://127.0.0.2:{}/hook",
            row.url.split(':').nth(2).unwrap().split('/').next().unwrap()
        );
        let moved = EndpointChanges { url: Some(other), ..Default::default() };
        let moved = setup.service.update(&setup.tenant, &admin(), id, moved, None).await.unwrap();
        assert!(moved.header_names.is_empty());
        assert!(endpoint_row(&setup.database, id).await.headers.is_none());
        // Chuyển sang máy khác kèm header mới: giữ header mới.
        let back = EndpointChanges {
            url: Some(row.url.clone()),
            headers: Some(headers(&[("X-Tenant", "acme")])),
            ..Default::default()
        };
        let back = setup.service.update(&setup.tenant, &admin(), id, back, None).await.unwrap();
        assert_eq!(back.header_names, ["x-tenant"]);

        // Bỏ hết header: lần gửi sau không còn.
        let clear = EndpointChanges { headers: Some(BTreeMap::new()), ..Default::default() };
        let updated = setup.service.update(&setup.tenant, &admin(), id, clear, None).await.unwrap();
        assert!(updated.header_names.is_empty());
        assert!(endpoint_row(&setup.database, id).await.headers.is_none());
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let newest = deliveries(&setup.database).await.into_iter().max_by_key(|row| row.id);
        setup.sender.run(&job(&setup.database, newest.unwrap().id, 1)).await.unwrap();
        let (seen, _) = receiver.requests.lock().unwrap().last().cloned().unwrap();
        assert!(!seen.contains_key("authorization"));
    })
    .await
    .unwrap();
}

/// Mỗi lần thử một dòng (số thứ tự, mã HTTP, thời gian, lỗi rút gọn), xem theo trang; lịch dọn xoá lần thử quá hạn
/// giữ mà không xoá lần gửi; xoá lần gửi thì lần thử đi theo.
#[tokio::test]
async fn lich_su_tung_lan_thu() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let id = endpoint_with(&setup, url, BTreeMap::new()).await.unwrap().endpoint.id;
        receiver.answers.lock().unwrap().extend([503]);
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let delivery = deliveries(&setup.database).await.pop().unwrap();
        assert!(setup.sender.run(&job(&setup.database, delivery.id, 1)).await.is_err());
        setup.sender.run(&job(&setup.database, delivery.id, 2)).await.unwrap();

        let rows = attempts(&setup.database).await;
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].attempt, rows[0].response_status), (1, Some(503)));
        assert!(rows[0].error.as_deref().unwrap().contains("503"));
        assert_eq!(
            (rows[1].attempt, rows[1].response_status, rows[1].error.as_deref()),
            (2, Some(200), None)
        );
        assert!(rows.iter().all(|row| row.duration_ms.is_some_and(|ms| ms >= 0)));

        let page =
            PageRequest::try_from(autoxide_kernel::pagination::PageQuery::default()).unwrap();
        let listed =
            setup.service.attempts(&setup.tenant, &admin(), delivery.id, &page).await.unwrap();
        // Mới trước.
        let numbers: Vec<i32> = listed.data.iter().map(|row| row.attempt).collect();
        assert_eq!(numbers, [2, 1]);
        let missing = setup
            .service
            .attempts(&setup.tenant, &admin(), Uuid::now_v7(), &page)
            .await
            .unwrap_err();
        assert_eq!(missing.code(), "webhooks.delivery_not_found");

        // Lần thử đầu quá hạn giữ (7 ngày): lịch dọn xoá nó, lần gửi còn nguyên.
        let old = Timestamp::now() - Duration::from_hours(24 * 8);
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction
            .update::<AttemptRow>()
            .set(AttemptRow::ATTEMPTED_AT, old)
            .filter(AttemptRow::ID.eq(rows[0].id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let manifest = crate::module().manifest();
        let cleanup = JobContext::for_database(
            setup.database.clone(),
            crate::delivery::CLEANUP_KIND,
            json!({}),
            1,
        )
        .declared_by(&manifest);
        crate::cleanup::Cleanup { keep_attempts_days: 7 }.run(&cleanup).await.unwrap();
        let left: Vec<i32> =
            attempts(&setup.database).await.iter().map(|row| row.attempt).collect();
        assert_eq!(left, [2]);
        assert!(find_delivery(&setup.database, delivery.id).await.unwrap().is_some());

        // Xoá endpoint: lần gửi và lần thử đi theo (khoá ngoại `ON DELETE CASCADE`).
        setup.service.delete(&setup.tenant, &admin(), id).await.unwrap();
        assert!(attempts(&setup.database).await.is_empty());
    })
    .await
    .unwrap();
}

/// Khách đặt `webhooks.pause_after_days` = 2: hỏng từ 3 ngày trước đã đủ tạm dừng (mặc định 5 ngày thì chưa).
#[tokio::test]
async fn nguong_tam_dung_theo_cai_dat_khach() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let id = endpoint_with(&setup, "https://example.com/h".to_owned(), BTreeMap::new())
            .await
            .unwrap()
            .endpoint
            .id;
        let three = Some(Timestamp::now() - Duration::from_hours(24 * 3));
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction
            .update::<EndpointRow>()
            .set(EndpointRow::FAILING_SINCE, three)
            .filter(EndpointRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let outbox = Outbox::standalone("webhooks", crate::events::all());
        let failing = || async {
            crate::service::Endpoint::from_row(endpoint_row(&setup.database, id).await).unwrap()
        };
        crate::health::failed(&outbox, setup.settings.as_ref(), &setup.tenant, &failing().await)
            .await
            .unwrap();
        assert!(endpoint_row(&setup.database, id).await.disabled_at.is_none());
        // Giá trị hỏng (ngoài 1–90): dùng mặc định, không làm hỏng việc gửi.
        setup.settings.set(setup.tenant.id(), "webhooks.pause_after_days", "0");
        crate::health::failed(&outbox, setup.settings.as_ref(), &setup.tenant, &failing().await)
            .await
            .unwrap();
        assert!(endpoint_row(&setup.database, id).await.disabled_at.is_none());
        setup.settings.set(setup.tenant.id(), "webhooks.pause_after_days", "2");
        crate::health::failed(&outbox, setup.settings.as_ref(), &setup.tenant, &failing().await)
            .await
            .unwrap();
        let row = endpoint_row(&setup.database, id).await;
        assert!(row.disabled_at.is_some());
        assert_eq!(row.paused_reason.as_deref(), Some(crate::health::DELIVERY_FAILING));
    })
    .await
    .unwrap();
}

/// Gửi thử: tối đa `TESTS_PER_MINUTE` lần mỗi phút cho một endpoint, rồi 429 kèm `Retry-After`; endpoint khác không bị
/// ảnh hưởng; mỗi lần gửi thử ghi event audit `webhooks.test_sent`. Người không thấy endpoint không làm cạn lượt.
#[tokio::test]
async fn gioi_han_tan_suat_gui_thu_theo_endpoint() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let new = || endpoint_with(&setup, "https://example.com/h".to_owned(), BTreeMap::new());
        let (first, second) = (new().await.unwrap().endpoint.id, new().await.unwrap().endpoint.id);
        let stranger = Uuid::now_v7();
        let missing = setup.service.send_test(&setup.tenant, &admin(), stranger).await.unwrap_err();
        assert_eq!(missing.code(), "webhooks.endpoint_not_found");
        for _ in 0..crate::service::TESTS_PER_MINUTE {
            setup.service.send_test(&setup.tenant, &admin(), first).await.unwrap();
        }
        let limited = setup.service.send_test(&setup.tenant, &admin(), first).await.unwrap_err();
        assert_eq!(limited.code(), "webhooks.rate_limited");
        assert!(limited.retry_after().is_some_and(|seconds| (1..=60).contains(&seconds)));
        setup.service.send_test(&setup.tenant, &admin(), second).await.unwrap();
        let audited = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.test_sent'",
        )
        .await;
        assert_eq!(audited, i64::from(crate::service::TESTS_PER_MINUTE) + 1);
    })
    .await
    .unwrap();
}

/// Gửi lại hàng loạt: tối đa 60 lời gọi mỗi giờ cho một endpoint.
#[tokio::test]
async fn gioi_han_tan_suat_gui_lai_hang_loat() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let id = endpoint_with(&setup, "https://example.com/h".to_owned(), BTreeMap::new())
            .await
            .unwrap()
            .endpoint
            .id;
        let since = Timestamp::now() - Duration::from_hours(1);
        for _ in 0..60 {
            setup.service.recover(&setup.tenant, &admin(), id, since).await.unwrap();
        }
        let limited = setup.service.recover(&setup.tenant, &admin(), id, since).await.unwrap_err();
        assert_eq!(limited.code(), "webhooks.rate_limited");
        assert!(limited.retry_after().is_some());
    })
    .await
    .unwrap();
}

/// REST và tool MCP mới: header tuỳ biến (chỉ tên trong câu trả lời, header hệ thống 422), lịch sử lần thử, event
/// mẫu (404 khi không có event).
#[tokio::test]
async fn rest_va_mcp_header_lan_thu_va_event_mau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .user("nobody", 2, &[])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT], "headers": {"Webhook-Id": "x"}});
        let refused = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused.json()["errors"][0]["field"], "headers.webhook-id");
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT], "headers": {"X-Api-Key": "k-123"}});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
        assert_eq!(created.json()["data"]["header_names"], json!(["x-api-key"]));
        assert!(!created.text().contains("k-123"));
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let patched = app
            .patch(&format!("/api/v1/webhooks/{id}"))
            .token("admin")
            .json(json!({"headers": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(patched.status_code(), StatusCode::OK, "{}", patched.text());
        assert_eq!(patched.json()["data"]["header_names"], json!([]));

        // Lịch sử lần thử của lần gửi thử (chưa chạy job: trang rỗng); người không có permission bị chặn.
        let sent = app.post(&format!("/api/v1/webhooks/{id}/test")).token("admin").send().await.unwrap();
        assert_eq!(sent.status_code(), StatusCode::ACCEPTED, "{}", sent.text());
        let delivery = sent.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/webhooks/deliveries/{delivery}/attempts");
        let listed = app.get(&path).token("admin").send().await.unwrap();
        assert_eq!(listed.status_code(), StatusCode::OK, "{}", listed.text());
        assert_eq!(listed.json()["data"], json!([]));
        assert_eq!(app.get(&path).token("nobody").send().await.unwrap().status_code(), StatusCode::FORBIDDEN);

        // Event mẫu: đúng dạng thân gửi đi.
        let example = app
            .get("/api/v1/webhooks/events/webhooks.endpoint_created/example")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(example.status_code(), StatusCode::OK, "{}", example.text());
        let body = example.json()["data"]["body"].clone();
        assert_eq!(body["type"], "webhooks.endpoint_created");
        assert_eq!(body["data"]["module"], "webhooks");
        assert!(body["data"]["payload"]["after"]["url"].is_string(), "{body}");
        let unknown = app.get("/api/v1/webhooks/events/nope.nothing/example").token("admin").send().await.unwrap();
        assert_eq!(unknown.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(unknown.json()["code"], "webhooks.event_not_found");

        let mcp = app.mcp("admin").await.unwrap();
        let listed = mcp
            .call_tool(tool("webhooks.list_attempts", json!({"delivery_id": delivery})))
            .await
            .unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"], json!([]));
        assert!(listed["pagination"].is_object());
        let example = mcp
            .call_tool(tool("webhooks.get_event_example", json!({"name": "webhooks.test_sent"})))
            .await
            .unwrap();
        let example = example.structured_content.unwrap();
        assert_eq!(example["data"]["body"]["type"], "webhooks.test_sent");
    })
    .await
    .unwrap();
}

/// Lần thử cuối hỏng hẳn vẫn có dòng lịch sử (số thứ tự = số lần thử).
#[tokio::test]
async fn lan_thu_cuoi_cung_co_lich_su() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        endpoint_with(&setup, url, BTreeMap::new()).await.unwrap();
        receiver.answers.lock().unwrap().push(500);
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let delivery = deliveries(&setup.database).await.pop().unwrap();
        assert!(setup.sender.run(&job(&setup.database, delivery.id, MAX_ATTEMPTS)).await.is_err());
        let rows = attempts(&setup.database).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].attempt, 1);
        assert_eq!(
            find_delivery(&setup.database, delivery.id).await.unwrap().unwrap().status,
            "failed"
        );
    })
    .await
    .unwrap();
}
