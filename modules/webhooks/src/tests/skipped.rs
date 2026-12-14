//! Event xảy ra lúc endpoint đang tắt thành lần gửi `skipped` và được gửi lại sau khi bật (một lần, kể cả gọi đồng
//! thời); thân lần gửi bị xoá sau hạn giữ; lọc theo thời gian dùng cận `id` trên index. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::tool;

use super::*;
use crate::delivery::{STATUS_SKIPPED, STATUS_SUCCEEDED};
use crate::service::{EndpointChanges, Recovered};

/// Endpoint của cả khách nhận mọi event, tới `url`.
async fn endpoint(setup: &Setup, url: String) -> Uuid {
    let input = NewEndpoint {
        org_id: None,
        url,
        description: String::new(),
        events: vec!["*".to_owned()],
        headers: Default::default(),
    };
    setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint.id
}

async fn turn(setup: &Setup, id: Uuid, disabled: bool) {
    let changes = EndpointChanges { disabled: Some(disabled), ..EndpointChanges::default() };
    setup.service.update(&setup.tenant, &admin(), id, changes, None).await.unwrap();
}

/// Một lần gửi ghi thẳng vào bảng: `status`, thân `body`, giữ thân từ `kept`.
fn row(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    endpoint: Uuid,
    status: &str,
    body: &str,
    kept: Option<Timestamp>,
) -> DeliveryRow {
    DeliveryRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        endpoint_id: endpoint,
        event_id: Uuid::now_v7(),
        event_name: DEMO_EVENT.to_owned(),
        body: body.to_owned(),
        status: status.to_owned(),
        attempts: 0,
        response_status: None,
        last_error: None,
        response_body: Some("ok".to_owned()),
        created_at: Timestamp::now(),
        last_attempt_at: None,
        delivered_at: None,
        retry_from: None,
        body_kept_since: kept,
        event_org_id: None,
        endpoint_version: None,
    }
}

async fn insert(tenant: &autoxide_kernel::tenancy::TenantContext, rows: Vec<DeliveryRow>) {
    let transaction = tenant.db().begin_write().await.unwrap();
    for row in rows {
        transaction.insert(row).exec().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

async fn jobs(database: &Database) -> i64 {
    count_rows(database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await
}

#[tokio::test]
async fn endpoint_tat_ghi_skipped_roi_gui_lai_mot_lan() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let id = endpoint(&setup, url).await;
        turn(&setup, id, true).await;

        // Event lúc endpoint tắt (giao hai lần): một lần gửi `skipped`, không job, thân giữ để gửi lại.
        let happened = event(&setup.database, DEMO_EVENT);
        setup.fanout.handle(&happened).await.unwrap();
        setup.fanout.handle(&happened).await.unwrap();
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), 1);
        let skipped = &rows[0];
        assert_eq!((skipped.status.as_str(), skipped.attempts), (STATUS_SKIPPED, 0));
        assert!(skipped.body_kept_since.is_some());
        assert!(skipped.body.contains(&happened.id.to_string()));
        assert_eq!(jobs(&setup.database).await, 0);

        // Danh sách lọc được theo `skipped`; gửi lại từng cái thì bị chặn (đi đường gửi lại cả loạt).
        let filter = crate::service::DeliveryFilter {
            status: Some(STATUS_SKIPPED.to_owned()),
            ..Default::default()
        };
        let page = autoxide_kernel::pagination::PageRequest::default();
        let listed =
            setup.service.all_deliveries(&setup.tenant, &admin(), &filter, &page).await.unwrap();
        assert_eq!(listed.data.len(), 1);
        let refused =
            setup.service.redeliver(&setup.tenant, &admin(), skipped.id).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.delivery_skipped");

        // Endpoint còn tắt: từ chối.
        let refused = setup.service.replay_skipped(&setup.tenant, &admin(), id).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.endpoint_disabled");

        // Một lần gửi bị bỏ qua đã quá hạn giữ thân: không gửi lại.
        let old = Timestamp::now() - Duration::from_days(8);
        insert(&setup.tenant, vec![row(&setup.tenant, id, STATUS_SKIPPED, "{}", Some(old))]).await;

        turn(&setup, id, false).await;
        let replayed = setup.service.replay_skipped(&setup.tenant, &admin(), id).await.unwrap();
        assert_eq!(replayed, Recovered { queued: 1, more: false });
        // Gọi lại: không gì để xếp nữa, không job trùng.
        let again = setup.service.replay_skipped(&setup.tenant, &admin(), id).await.unwrap();
        assert_eq!(again, Recovered { queued: 0, more: false });
        assert_eq!(jobs(&setup.database).await, 1);
        let audit = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.deliveries_recovered'",
        )
        .await;
        assert_eq!(audit, 1);

        let reopened = find_delivery(&setup.database, skipped.id).await.unwrap().unwrap();
        assert_eq!(reopened.status, "pending");
        assert_eq!(reopened.body_kept_since, None);
        setup.sender.run(&job(&setup.database, skipped.id, 1)).await.unwrap();
        let sent = find_delivery(&setup.database, skipped.id).await.unwrap().unwrap();
        assert_eq!(sent.status, STATUS_SUCCEEDED);
        assert!(sent.body_kept_since.is_some(), "xong thì bắt đầu đếm hạn giữ thân");
        let requests = receiver.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0["webhook-id"], skipped.id.to_string());
        assert_eq!(requests[0].1, skipped.body);
    })
    .await
    .unwrap();
}

/// Nhiều lời gọi gửi lại cùng lúc: mỗi lần gửi bị bỏ qua được xếp đúng một lần (một job).
#[tokio::test]
async fn gui_lai_skipped_dong_thoi_khong_trung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let id = endpoint(&setup, "https://example.com/h".to_owned()).await;
        let now = Timestamp::now();
        let rows =
            (0..30).map(|_| row(&setup.tenant, id, STATUS_SKIPPED, "{}", Some(now))).collect();
        insert(&setup.tenant, rows).await;
        let before = jobs(&setup.database).await;
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (service, tenant) = (setup.service.clone(), setup.tenant.clone());
                tokio::spawn(async move { service.replay_skipped(&tenant, &admin(), id).await })
            })
            .collect();
        let mut queued = 0;
        for handle in handles {
            // Postgres: lời gọi đụng độ ghi có thể bị từ chối (gọi lại được); không bao giờ xếp trùng.
            if let Ok(replayed) = handle.await.unwrap() {
                queued += replayed.queued;
            }
        }
        queued += setup.service.replay_skipped(&setup.tenant, &admin(), id).await.unwrap().queued;
        assert_eq!(queued, 30);
        assert_eq!(jobs(&setup.database).await, before + 30);
    })
    .await
    .unwrap();
}

/// Lịch dọn xoá thân (và phần đầu câu trả lời) của lần gửi đã xong quá hạn, giữ dòng; lần gửi mất thân không gửi lại
/// được, chi tiết trả `payload: null`. REST đòi phiên vừa xác nhận lại; tool MCP từ chối AI agent khi chưa có người
/// duyệt.
#[tokio::test]
async fn xoa_than_qua_han_va_gui_lai_qua_rest() {
    TestDatabase::run(async |test| {
        let window = Duration::from_mins(15);
        let stale = Principal::new(Uuid::from_u128(3), ["webhooks.manage".to_owned()])
            .with_step_up(StepUp::new(None, window));
        let robot = Principal::new(Uuid::from_u128(9), ["webhooks.manage".to_owned()])
            .via_api_key(Uuid::from_u128(0x70))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .principal("stale", stale)
            .principal("robot", robot)
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
        let id: Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - Duration::from_days(8);
        let expired = row(&tenant, id, STATUS_SUCCEEDED, "{\"a\":1}", Some(old));
        let fresh = row(&tenant, id, STATUS_SUCCEEDED, "{\"a\":2}", Some(now));
        let waiting = row(&tenant, id, "pending", "{\"a\":3}", None);
        let skipped = row(&tenant, id, STATUS_SKIPPED, "{\"a\":4}", Some(now));
        // Lần gửi đã xong mà không có mốc giữ thân (ghi trước khi có cột, hay máy chủ bản cũ): mốc là lần thử cuối,
        // không có thì lúc tạo.
        let unmarked = |status: &str, body: &str, created: Timestamp, last: Option<Timestamp>| {
            let mut one = row(&tenant, id, status, body, None);
            (one.id, one.created_at, one.last_attempt_at) = (id_at(created), created, last);
            one
        };
        let nine = now - Duration::from_days(9);
        let tried_long_ago = unmarked("failed", "{\"a\":5}", nine, Some(old));
        let tried_lately = unmarked(STATUS_SUCCEEDED, "{\"a\":6}", nine, Some(now));
        let never_tried = unmarked("sandboxed", "{\"a\":7}", old, None);
        // Lần gửi bị bỏ qua đã mất thân: gửi lại từng cái báo thân đã xoá.
        let skipped_gone = row(&tenant, id, STATUS_SKIPPED, "", None);
        let ids = [
            expired.id,
            fresh.id,
            waiting.id,
            skipped.id,
            tried_long_ago.id,
            tried_lately.id,
            never_tried.id,
            skipped_gone.id,
        ];
        insert(
            &tenant,
            vec![
                expired,
                fresh,
                waiting,
                skipped,
                tried_long_ago,
                tried_lately,
                never_tried,
                skipped_gone,
            ],
        )
        .await;

        let manifest = crate::module().manifest();
        let cleanup = JobContext::for_database(
            app.database().clone(),
            crate::delivery::CLEANUP_KIND,
            json!({}),
            1,
        )
        .declared_by(&manifest);
        crate::cleanup::Cleanup { keep_attempts_days: 30, keep_bodies_days: 7 }
            .run(&cleanup)
            .await
            .unwrap();
        let after = |id: Uuid| {
            let database = app.database().clone();
            async move { find_delivery(&database, id).await.unwrap().unwrap() }
        };
        let gone = after(ids[0]).await;
        assert_eq!(
            (gone.body.as_str(), gone.response_body, gone.body_kept_since),
            ("", None, None)
        );
        assert_eq!((gone.status.as_str(), gone.response_status), (STATUS_SUCCEEDED, None));
        assert_eq!(after(ids[1]).await.body, "{\"a\":2}");
        assert_eq!(after(ids[2]).await.body, "{\"a\":3}");
        let gone = after(ids[4]).await;
        assert_eq!(
            (gone.body.as_str(), gone.response_body, gone.status.as_str()),
            ("", None, "failed")
        );
        assert_eq!(after(ids[5]).await.body, "{\"a\":6}");
        assert_eq!(after(ids[6]).await.body, "");

        let detail =
            app.get(&format!("/api/v1/webhooks/deliveries/{}", ids[0])).token("admin").send();
        let detail = detail.await.unwrap().json();
        assert!(detail["data"]["payload"].is_null(), "{detail}");
        assert_eq!(detail["data"]["status"], STATUS_SUCCEEDED);
        let path = format!("/api/v1/webhooks/deliveries/{}/redeliver", ids[0]);
        let answer = app.post(&path).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "webhooks.delivery_body_removed");
        let path = format!("/api/v1/webhooks/deliveries/{}/redeliver", ids[7]);
        let answer = app.post(&path).token("admin").send().await.unwrap();
        assert_eq!(answer.json()["code"], "webhooks.delivery_body_removed");

        // Gửi lại lần bị bỏ qua: phiên cũ → 401; AI agent qua MCP → cần người duyệt; quản trị viên → 202.
        let path = format!("/api/v1/webhooks/{id}/replay-skipped");
        let answer = app.post(&path).token("stale").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(answer.json()["code"], "step_up_required");
        let mcp = app.mcp("robot").await.unwrap();
        let refused = mcp.call_tool(tool("webhooks.replay_skipped", json!({"id": id}))).await;
        let refused = format!("{refused:?}");
        assert!(refused.contains("approval_required"), "{refused}");
        let answer = app.post(&path).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        assert_eq!(answer.json()["data"], json!({"queued": 1, "more": false}));
        assert_eq!(after(ids[3]).await.status, "pending");
        let mcp = app.mcp("admin").await.unwrap();
        let again = mcp.call_tool(tool("webhooks.replay_skipped", json!({"id": id}))).await;
        let again = again.unwrap().structured_content.unwrap();
        assert_eq!(again["data"], json!({"queued": 0, "more": false}), "{again}");
    })
    .await
    .unwrap();
}

/// Endpoint tắt lâu hơn hạn giữ thân thì event không còn ghi `skipped` (không gửi lại được nữa); dòng endpoint tắt
/// hỏng không làm bộ nhận event lỗi (giao lại mãi), chỉ bị bỏ qua.
#[tokio::test]
async fn endpoint_tat_lau_hay_dong_hong_khong_ghi_skipped() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let long_off = endpoint(&setup, "https://example.com/a".to_owned()).await;
        let broken = endpoint(&setup, "https://example.com/b".to_owned()).await;
        turn(&setup, long_off, true).await;
        turn(&setup, broken, true).await;
        let write = setup.tenant.db().begin_write().await.unwrap();
        let long_ago = Timestamp::now() - Duration::from_days(8);
        write
            .update::<EndpointRow>()
            .set(EndpointRow::DISABLED_AT, Some(long_ago))
            .filter(EndpointRow::ID.eq(long_off))
            .exec()
            .await
            .unwrap();
        write
            .update::<EndpointRow>()
            .set(EndpointRow::EVENTS, "not a list".to_owned())
            .filter(EndpointRow::ID.eq(broken))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        assert!(deliveries(&setup.database).await.is_empty());
    })
    .await
    .unwrap();
}

/// Câu đọc endpoint của bộ nhận event chỉ lấy endpoint đang bật hay tắt trong hạn giữ thân: endpoint tắt 6 ngày
/// (hạn 7) vẫn ghi `skipped`, tắt 8 ngày thì không ghi gì, đang bật thì `pending` — giao lại cũng không tạo trùng.
#[tokio::test]
async fn chi_doc_endpoint_bat_hay_tat_trong_han() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let on = endpoint(&setup, "https://example.com/on".to_owned()).await;
        let recent = endpoint(&setup, "https://example.com/recent".to_owned()).await;
        let old = endpoint(&setup, "https://example.com/old".to_owned()).await;
        turn(&setup, recent, true).await;
        turn(&setup, old, true).await;
        let write = setup.tenant.db().begin_write().await.unwrap();
        for (id, days) in [(recent, 6), (old, 8)] {
            write
                .update::<EndpointRow>()
                .set(EndpointRow::DISABLED_AT, Some(Timestamp::now() - Duration::from_days(days)))
                .filter(EndpointRow::ID.eq(id))
                .exec()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();

        let happened = event(&setup.database, DEMO_EVENT);
        setup.fanout.handle(&happened).await.unwrap();
        setup.fanout.handle(&happened).await.unwrap();
        let mut got: Vec<(Uuid, String)> = deliveries(&setup.database)
            .await
            .into_iter()
            .map(|row| (row.endpoint_id, row.status))
            .collect();
        got.sort();
        let mut want = vec![
            (on, crate::delivery::STATUS_PENDING.to_owned()),
            (recent, STATUS_SKIPPED.to_owned()),
        ];
        want.sort();
        assert_eq!(got, want);
        assert_eq!(jobs(&setup.database).await, 1);
    })
    .await
    .unwrap();
}

/// Lọc `from` / `to` thêm cận `id` (UUIDv7) để index `(…, id)` chỉ đọc khoảng thời gian đó; kết quả đúng theo
/// `created_at`. Kế hoạch đọc trên cả SQLite và Postgres.
#[tokio::test]
async fn loc_thoi_gian_dung_can_id() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        let id: Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let tenant = app.default_tenant();
        // 2000 lần gửi trong 2000 phút: id mang đúng mốc tạo (như khi máy chủ ghi).
        let start = Timestamp::now() - Duration::from_days(2);
        let transaction = tenant.db().begin_write().await.unwrap();
        for index in 0..2000i64 {
            let at = start + Duration::from_mins(index);
            let mut one = row(&tenant, id, STATUS_SUCCEEDED, "{}", Some(at));
            one.id = id_at(at);
            one.created_at = at;
            transaction.insert(one).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let database = all_tenants(app.database());
        if test.backend() == autoxide_kernel::config::DatabaseBackend::Postgres {
            let transaction = database.begin_write().await.unwrap();
            transaction.sql("ANALYZE webhooks_delivery").execute().await.unwrap();
            transaction.commit().await.unwrap();
        }
        let from = start + Duration::from_mins(100);
        let to = start + Duration::from_mins(110);
        let stamp = |at: Timestamp| serde_json::to_value(at).unwrap().as_str().unwrap().to_owned();
        let url = format!("/api/v1/webhooks/deliveries?from={}&to={}", stamp(from), stamp(to));
        let (answer, statements) = app.statements(app.get(&url).token("admin").send()).await;
        let page = answer.unwrap().json();
        assert_eq!(page["data"].as_array().unwrap().len(), 10, "{page}");

        let sql = statements
            .iter()
            .find(|sql| sql.contains("FROM \"webhooks_delivery\"") && sql.contains("LIMIT"))
            .unwrap_or_else(|| panic!("{statements:#?}"));
        let lower = crate::service::first_id_at(from - Duration::from_mins(1));
        let upper = crate::service::first_id_at(to + Duration::from_mins(1));
        let plan = if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            database
                .read()
                .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
                .all::<(i64, i64, i64, String)>()
                .await
                .unwrap()
                .into_iter()
                .map(|(_, _, _, detail)| detail)
                .collect::<Vec<_>>()
        } else {
            let inlined = inline(sql, tenant.id().as_uuid(), id, from, to, lower, upper);
            database
                .read()
                .sql(&format!("EXPLAIN {inlined}"))
                .all::<(String,)>()
                .await
                .unwrap()
                .into_iter()
                .map(|(line,)| line)
                .collect()
        };
        let text = plan.join("\n");
        // Không quét cả bảng: index đọc đúng khoảng thời gian. SQLite: index `(…, id)` theo cận `id` (`id>? AND id<?`).
        // Postgres chọn theo thống kê giữa cận `id` (index `(…, id)`) và cận `created_at` (index của lịch dọn): cả hai
        // đều chỉ đọc khoảng đó — kiểm có `Index Cond` mang cận khoảng.
        assert!(!text.contains("SCAN webhooks_delivery") && !text.contains("Seq Scan"), "{text}");
        let ranged = if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            text.contains("id>?") && text.contains("id<?")
        } else {
            plan.iter().any(|line| {
                line.contains("Index Cond")
                    && (line.contains("(id >=") || line.contains("(created_at >="))
            })
        };
        assert!(ranged, "{text}");
    })
    .await
    .unwrap();
}

/// Câu `sql` của Postgres với mỗi `$n` thay bằng giá trị thật, đoán theo chữ đứng trước (Postgres không `EXPLAIN` câu
/// còn tham số qua đường này).
fn inline(
    sql: &str,
    tenant: Uuid,
    endpoint: Uuid,
    from: Timestamp,
    to: Timestamp,
    lower: Uuid,
    upper: Uuid,
) -> String {
    let text = |at: Timestamp| serde_json::to_value(at).unwrap().as_str().unwrap().to_owned();
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let before = &inlined[inlined.len().saturating_sub(30)..];
        let value = if before.ends_with("LIMIT ") {
            "51".to_owned()
        } else if before.contains("\"tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if before.contains("\"endpoint_id\" IN (") || before.contains("\"endpoint_id\" = ") {
            format!("'{endpoint}'::uuid")
        } else if before.contains("\"created_at\" >= ") {
            format!("'{}'::timestamptz", text(from))
        } else if before.contains("\"created_at\" < ") {
            format!("'{}'::timestamptz", text(to))
        } else if before.contains("\"id\" >= ") {
            format!("'{lower}'::uuid")
        } else if before.contains("\"id\" < ") {
            format!("'{upper}'::uuid")
        } else {
            panic!("unknown parameter after `{before}` in {sql}")
        };
        inlined.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    inlined.push_str(rest);
    inlined
}
