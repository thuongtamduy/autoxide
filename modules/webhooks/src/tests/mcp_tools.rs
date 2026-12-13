//! Tool MCP quản lý endpoint (`list_event_types`, `get_endpoint`, `create_endpoint`, `update_endpoint`,
//! `delete_endpoint`, `rotate_secret`), `order` của tool danh sách, và bộ lọc / index của danh sách lần gửi — trên
//! SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::mcp::CallToolResult;
use autoxide_testkit::tool;

use super::*;

/// Ghi một lần gửi thẳng vào bảng (tới `endpoint`, `created` giây sau mốc `start`).
async fn insert_delivery(
    app: &TestApp,
    endpoint: Uuid,
    event_name: &str,
    status: &str,
    created_at: Timestamp,
) -> Uuid {
    let tenant = app.default_tenant();
    let transaction = tenant.db().begin_write().await.unwrap();
    let row = DeliveryRow {
        tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
        id: id_at(created_at),
        endpoint_id: endpoint,
        event_id: Uuid::now_v7(),
        event_name: event_name.to_owned(),
        body: "{}".to_owned(),
        status: status.to_owned(),
        attempts: 1,
        response_status: None,
        last_error: None,
        response_body: None,
        created_at,
        last_attempt_at: None,
        delivered_at: None,
        retry_from: None,
        body_kept_since: None,
        event_org_id: None,
        endpoint_version: None,
    };
    let id = row.id;
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
    id
}

/// Thời điểm dạng RFC 3339 `…Z` (không có `+`, dùng được trong query string).
fn q(at: Timestamp) -> String {
    serde_json::to_value(at).unwrap().as_str().unwrap().to_owned()
}

/// Lời gọi tool bị từ chối (lỗi giao thức hay kết quả `isError`); trả nội dung lỗi.
fn refusal(result: Result<CallToolResult, impl std::fmt::Debug>) -> Option<String> {
    match result {
        Err(error) => Some(format!("{error:?}")),
        Ok(result) if result.is_error == Some(true) => Some(format!("{result:?}")),
        Ok(_) => None,
    }
}

fn ids(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Vòng đời endpoint qua MCP: tạo (secret chỉ một lần), xem, đổi, xoay secret, xoá; thiếu permission, khách khác và
/// phiên cũ bị chặn như REST.
#[tokio::test]
async fn tool_quan_ly_endpoint() {
    TestDatabase::run(async |test| {
        let window = Duration::from_mins(15);
        let robot = Principal::new(Uuid::from_u128(9), ["webhooks.manage".to_owned()])
            .via_api_key(Uuid::from_u128(0x70))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let stale = Principal::new(Uuid::from_u128(3), ["webhooks.manage".to_owned()])
            .with_step_up(StepUp::new(None, window));
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .user("nobody", 2, &[])
            .principal("stale", stale)
            .principal("robot", robot)
            .module(Demo)
            .module(crate::module())
            .tenant("beta")
            .user_in("beta", "eve", 0xe7e, &["webhooks.manage"])
            .build()
            .await
            .unwrap();
        let mcp = app.mcp("admin").await.unwrap();

        // Sổ event: theo tên, `order=desc` đảo chiều.
        let listed = mcp.call_tool(tool("webhooks.list_event_types", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        let names: Vec<&str> = listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&DEMO_EVENT), "{names:?}");
        assert!(names.is_sorted(), "{names:?}");
        let reversed = mcp
            .call_tool(tool("webhooks.list_event_types", json!({"order": "desc"})))
            .await
            .unwrap();
        let reversed = reversed.structured_content.unwrap();
        assert_eq!(reversed["data"][0]["name"], json!(names.last().unwrap()));

        // Tạo: secret trả một lần; đọc lại không có secret.
        let created = mcp
            .call_tool(tool(
                "webhooks.create_endpoint",
                json!({"url": "https://example.com/h", "events": [DEMO_EVENT]}),
            ))
            .await
            .unwrap();
        let created = created.structured_content.unwrap();
        assert!(created["data"]["secret"].as_str().unwrap().starts_with("whsec_"), "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let got = mcp.call_tool(tool("webhooks.get_endpoint", json!({"id": id}))).await.unwrap();
        let got = got.structured_content.unwrap();
        assert_eq!(got["data"]["url"], "https://example.com/h");
        assert!(got["data"].get("secret").is_none());
        assert!(got["data"]["last_delivery"].is_null());

        // Đổi mô tả, rồi tắt.
        let changed = mcp
            .call_tool(tool("webhooks.update_endpoint", json!({"id": id, "description": "CRM"})))
            .await
            .unwrap();
        assert_eq!(changed.structured_content.unwrap()["data"]["description"], "CRM");
        let off = mcp
            .call_tool(tool("webhooks.update_endpoint", json!({"id": id, "disabled": true})))
            .await
            .unwrap();
        assert!(!off.structured_content.unwrap()["data"]["disabled_at"].is_null());
        // Giá trị sai: 422 như REST (tên event lạ).
        let bad = mcp
            .call_tool(tool(
                "webhooks.update_endpoint",
                json!({"id": id, "events": ["nope.unknown"]}),
            ))
            .await;
        assert!(refusal(bad).is_some());

        // Xoay secret: secret mới; quá 72 giờ bị từ chối.
        let rotated = mcp
            .call_tool(tool("webhooks.rotate_secret", json!({"id": id, "keep_previous_hours": 2})))
            .await
            .unwrap();
        assert!(
            rotated.structured_content.unwrap()["data"]["secret"]
                .as_str()
                .unwrap()
                .starts_with("whsec_")
        );
        let too_long = mcp
            .call_tool(tool("webhooks.rotate_secret", json!({"id": id, "keep_previous_hours": 73})))
            .await;
        assert!(refusal(too_long).is_some());

        // Thiếu permission: mọi tool mới bị từ chối.
        let nobody = app.mcp("nobody").await.unwrap();
        for (name, arguments) in [
            ("webhooks.list_event_types", json!({})),
            ("webhooks.get_endpoint", json!({"id": id})),
            ("webhooks.create_endpoint", json!({"url": "https://example.com/h", "events": ["*"]})),
            ("webhooks.update_endpoint", json!({"id": id, "description": "x"})),
            ("webhooks.delete_endpoint", json!({"id": id})),
            ("webhooks.rotate_secret", json!({"id": id})),
        ] {
            assert!(refusal(nobody.call_tool(tool(name, arguments)).await).is_some(), "{name}");
        }

        // Khách khác không thấy, không đổi, không xoá, không xoay secret của endpoint này.
        let eve = app.mcp("eve").await.unwrap();
        for (name, arguments) in [
            ("webhooks.get_endpoint", json!({"id": id})),
            ("webhooks.update_endpoint", json!({"id": id, "description": "x"})),
            ("webhooks.delete_endpoint", json!({"id": id})),
            ("webhooks.rotate_secret", json!({"id": id})),
        ] {
            assert!(refusal(eve.call_tool(tool(name, arguments)).await).is_some(), "{name}");
        }

        // Phiên cũ (không xác nhận lại): tạo, đổi nơi nhận, bật lại và xoay secret đòi `step_up_required`; đổi mô
        // tả và tắt thì không.
        let old = app.mcp("stale").await.unwrap();
        for (name, arguments) in [
            ("webhooks.create_endpoint", json!({"url": "https://example.com/h", "events": ["*"]})),
            ("webhooks.update_endpoint", json!({"id": id, "url": "https://example.org/x"})),
            ("webhooks.update_endpoint", json!({"id": id, "disabled": false})),
            ("webhooks.rotate_secret", json!({"id": id})),
        ] {
            let refused = refusal(old.call_tool(tool(name, arguments)).await).unwrap_or_default();
            assert!(refused.contains("step_up_required"), "{name}: {refused}");
        }
        let kept = old
            .call_tool(tool("webhooks.update_endpoint", json!({"id": id, "description": "ok"})))
            .await;
        assert!(refusal(kept).is_none());

        // AI agent xoá endpoint: tool từ chối `approval_required` (REST chờ người duyệt); endpoint còn nguyên.
        let agent = app.mcp("robot").await.unwrap();
        let refused = agent.call_tool(tool("webhooks.delete_endpoint", json!({"id": id}))).await;
        assert!(refusal(refused).unwrap().contains("approval_required"));
        assert!(
            refusal(mcp.call_tool(tool("webhooks.get_endpoint", json!({"id": id}))).await)
                .is_none()
        );

        // Xoá: lần sau không còn.
        let deleted =
            mcp.call_tool(tool("webhooks.delete_endpoint", json!({"id": id}))).await.unwrap();
        assert_eq!(deleted.structured_content.unwrap()["data"]["deleted"], json!(id));
        assert!(
            refusal(mcp.call_tool(tool("webhooks.get_endpoint", json!({"id": id}))).await)
                .is_some()
        );
    })
    .await
    .unwrap();
}

/// Danh sách lần gửi lọc theo trạng thái, tên event, khoảng thời gian và `order`, ở REST và MCP; lọc theo trạng thái
/// đi theo index `(tenant_id, status, id)` (SQLite: đọc kế hoạch).
#[tokio::test]
async fn danh_sach_lan_gui_loc_va_sap_xep() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        let endpoint: Uuid = created.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let start = Timestamp::now() - Duration::from_hours(10);
        let hour = |n: i64| start + Duration::from_hours(n);
        let a = insert_delivery(&app, endpoint, DEMO_EVENT, "failed", hour(1)).await;
        let b = insert_delivery(&app, endpoint, "webhooks.test", "succeeded", hour(2)).await;
        let c = insert_delivery(&app, endpoint, DEMO_EVENT, "succeeded", hour(3)).await;
        let d = insert_delivery(&app, endpoint, DEMO_EVENT, "failed", hour(4)).await;
        let s = |ids: &[Uuid]| ids.iter().map(Uuid::to_string).collect::<Vec<_>>();

        let get = async |query: &str| {
            let answer = app
                .get(&format!("/api/v1/webhooks/deliveries{query}"))
                .token("admin")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{query}: {}", answer.text());
            ids(&answer.json())
        };
        assert_eq!(get("").await, s(&[d, c, b, a]));
        assert_eq!(get("?order=asc").await, s(&[a, b, c, d]));
        assert_eq!(get("?status=failed").await, s(&[d, a]));
        assert_eq!(get("?event_name=webhooks.test").await, s(&[b]));
        assert_eq!(get(&format!("?event_name={DEMO_EVENT}&status=succeeded")).await, s(&[c]));
        // `from` gồm, `to` không gồm.
        let range = |from: i64, to: i64| format!("?from={}&to={}", q(hour(from)), q(hour(to)));
        assert_eq!(get(&range(2, 4)).await, s(&[c, b]));
        assert_eq!(get(&format!("?from={}", q(hour(3)))).await, s(&[d, c]));
        assert_eq!(get(&format!("?to={}", q(hour(2)))).await, s(&[a]));
        // `to` không sau `from`, hay trạng thái lạ: 422.
        for query in [range(3, 3), range(4, 1), "?status=lost".to_owned()] {
            let answer =
                app.get(&format!("/api/v1/webhooks/deliveries{query}")).token("admin").send().await;
            assert_eq!(answer.unwrap().status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        }

        // MCP: cùng bộ lọc và `order`.
        let mcp = app.mcp("admin").await.unwrap();
        let listed = mcp
            .call_tool(tool(
                "webhooks.list_deliveries",
                json!({"event_name": DEMO_EVENT, "from": hour(2), "order": "asc"}),
            ))
            .await
            .unwrap();
        assert_eq!(ids(&listed.structured_content.unwrap()), s(&[c, d]));
        let listed =
            mcp.call_tool(tool("webhooks.list_endpoints", json!({"order": "asc"}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"].as_array().unwrap().len(), 1);
        let bad = mcp
            .call_tool(tool("webhooks.list_deliveries", json!({"from": hour(3), "to": hour(1)})))
            .await;
        assert!(refusal(bad).is_some());

        // Kế hoạch: lọc theo trạng thái / tên event dùng index khớp (SQLite; Postgres chọn theo thống kê, bảng thử
        // quá nhỏ để kế hoạch có ý nghĩa).
        if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            for (query, index) in [
                ("?status=failed", "status_idx"),
                // Một endpoint trong phạm vi: `(tenant_id, endpoint_id, id)` cũng đọc đúng thứ tự, planner có thể chọn nó.
                ("?event_name=webhooks.test", "webhooks_delivery_e"),
            ] {
                let (answer, statements) = app
                    .statements(
                        app.get(&format!("/api/v1/webhooks/deliveries{query}"))
                            .token("admin")
                            .send(),
                    )
                    .await;
                answer.unwrap();
                let sql = statements
                    .iter()
                    .find(|sql| {
                        sql.starts_with("SELECT") && sql.contains("FROM \"webhooks_delivery\"")
                    })
                    .unwrap_or_else(|| panic!("{statements:#?}"));
                let plan = all_tenants(app.database())
                    .read()
                    .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .all::<(i64, i64, i64, String)>()
                    .await
                    .unwrap();
                let details: Vec<&str> =
                    plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
                assert!(
                    details.iter().any(|detail| detail.contains(index)),
                    "{query} does not use {index}: {details:#?}"
                );
                assert!(
                    details.iter().all(|detail| !detail.contains("TEMP B-TREE")),
                    "{query} sorts instead of reading the index in order: {details:#?}"
                );
            }
        }
    })
    .await
    .unwrap();
}
