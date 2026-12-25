//! Người quản lý webhook không có quyền xem dữ liệu cá nhân của một event thì không đọc được thân đã gửi (và thân phản hồi, có
//! thể chép lại thân) ở REST, MCP, GraphQL — như nhật ký kiểm toán; trạng thái, thời điểm, mã phản hồi, loại event và lý do che
//! vẫn thấy. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::tool;

use super::*;

const EMAIL: &str = "ada@example.com";
/// Event của một module không chạy (không ai khai).
const UNKNOWN_EVENT: &str = "gone.thing_happened";

/// Module `demo` giả với event mang dữ liệu cá nhân.
struct People;

impl Module for People {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").permissions([DEMO_PERSONAL]).events([
            EventInfo::new(DEMO_EVENT, "Something happened."),
            EventInfo::new(PERSONAL_EVENT, "Something happened.").personal(DEMO_PERSONAL),
        ])
    }
}

async fn get(app: &TestApp, who: &str, path: &str) -> (StatusCode, Value) {
    let path = format!("/api/v1/webhooks{path}");
    let answer = app.get(&path).token(who).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Lần gửi đã xong của `event` tới `endpoint`; thân và thân phản hồi đều nêu email.
async fn delivered(app: &TestApp, endpoint: Uuid, event: &str) -> Uuid {
    let tenant = app.default_tenant();
    let now = Timestamp::now();
    let row = DeliveryRow {
        tenant_id: TenantKey::new(tenant.id()),
        id: Uuid::now_v7(),
        endpoint_id: endpoint,
        event_id: Uuid::now_v7(),
        event_name: event.to_owned(),
        body: json!({"type": event, "data": {"payload": {"email": EMAIL}}}).to_string(),
        status: "succeeded".to_owned(),
        attempts: 1,
        response_status: Some(202),
        last_error: None,
        response_body: Some(format!("received {EMAIL}")),
        created_at: now,
        last_attempt_at: Some(now),
        delivered_at: Some(now),
        retry_from: None,
        body_kept_since: Some(now),
        event_org_id: None,
        endpoint_version: None,
    };
    let id = row.id;
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
    id
}

#[tokio::test]
async fn khong_co_quyen_du_lieu_ca_nhan_thi_khong_doc_duoc_than() {
    TestDatabase::run(async |test| {
        let stale = Principal::new(
            Uuid::from_u128(4),
            ["webhooks.manage".to_owned(), "demo.read_personal".to_owned()],
        )
        .with_step_up(
            StepUp::new(None, Duration::from_mins(15))
                .with_marked(["demo.read_personal".to_owned()]),
        );
        let app = TestApp::builder(test)
            .user("clerk", 1, &["webhooks.manage"])
            .user("officer", 2, &["webhooks.manage", "demo.read_personal"])
            .principal("stale", stale)
            .module(People)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": ["demo.*"]});
        // Đăng ký event mang dữ liệu cá nhân (kể cả qua mẫu) về địa chỉ của mình: cần chính quyền đó.
        for events in [json!(["*"]), json!(["demo.*"]), json!([PERSONAL_EVENT])] {
            let body = json!({"url": "https://clerk.example/h", "events": events});
            let refused =
                app.post("/api/v1/webhooks").token("clerk").json(body).send().await.unwrap();
            assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{events}");
            assert_eq!(refused.json()["code"], "permission_denied");
        }
        let made = app.post("/api/v1/webhooks").token("officer").json(body).send().await.unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
        let endpoint: Uuid = made.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let personal = delivered(&app, endpoint, PERSONAL_EVENT).await;
        let plain = delivered(&app, endpoint, DEMO_EVENT).await;
        let unknown = delivered(&app, endpoint, UNKNOWN_EVENT).await;

        // Thiếu quyền: thân và thân phản hồi bị che, phần để xử lý sự cố còn nguyên.
        let (status, detail) = get(&app, "clerk", &format!("/deliveries/{personal}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert!(!detail.to_string().contains(EMAIL), "{detail}");
        let data = &detail["data"];
        assert!(data["payload"].is_null() && data["response_body"].is_null(), "{detail}");
        assert_eq!(
            data["withheld"],
            json!({"reason": "personal_data", "permission": "demo.read_personal"})
        );
        assert_eq!(data["event_name"], PERSONAL_EVENT);
        assert_eq!((&data["status"], &data["response_status"]), (&json!("succeeded"), &json!(202)));
        assert!(data["delivered_at"].is_string() && data["event_id"].is_string(), "{detail}");

        // Có quyền: đủ, không có lý do che. Phiên cũ của người có quyền: hỏi xác nhận lại, không che lặng lẽ.
        let (_, detail) = get(&app, "officer", &format!("/deliveries/{personal}")).await;
        assert_eq!(detail["data"]["payload"]["data"]["payload"]["email"], EMAIL, "{detail}");
        assert_eq!(detail["data"]["response_body"], format!("received {EMAIL}"));
        assert!(detail["data"]["withheld"].is_null(), "{detail}");
        let (status, refused) = get(&app, "stale", &format!("/deliveries/{personal}")).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required"))
        );

        // Event không mang dữ liệu cá nhân: như trước. Event không ai khai: không ai thấy thân.
        let (_, detail) = get(&app, "clerk", &format!("/deliveries/{plain}")).await;
        assert!(detail["data"]["payload"].is_object(), "{detail}");
        assert!(detail["data"]["withheld"].is_null(), "{detail}");
        let (_, detail) = get(&app, "officer", &format!("/deliveries/{unknown}")).await;
        assert!(!detail.to_string().contains(EMAIL), "{detail}");
        assert_eq!(
            detail["data"]["withheld"],
            json!({"reason": "event_not_declared", "permission": null})
        );

        // Mọi đường đọc khác không mang thân: danh sách, lần thử, endpoint kèm lần gửi mới nhất.
        for path in [
            "/deliveries".to_owned(),
            format!("/{endpoint}/deliveries"),
            format!("/deliveries/{personal}/attempts"),
            format!("/{endpoint}"),
            String::new(),
        ] {
            let (status, body) = get(&app, "clerk", &path).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            assert!(!body.to_string().contains(EMAIL), "{path}: {body}");
        }

        // MCP và GraphQL: cùng câu trả lời. Gửi lại: chỉ trả trạng thái.
        for (who, seen) in [("clerk", false), ("officer", true)] {
            let mcp = app.mcp(who).await.unwrap();
            let got = mcp
                .call_tool(tool("webhooks.get_delivery", json!({"id": personal})))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(got.to_string().contains(EMAIL), seen, "{who}: {got}");
            assert_eq!(got["data"]["withheld"].is_null(), seen, "{who}: {got}");
            mcp.cancel().await.unwrap();
            let query = format!("{{ webhooks_get_webhook_delivery(id: \"{personal}\") }}");
            let answer = app
                .post("/api/v1/graphql")
                .token(who)
                .without_idempotency_key()
                .json(json!({"query": query}))
                .send()
                .await
                .unwrap()
                .json();
            assert!(answer.get("errors").is_none(), "{who}: {answer}");
            assert_eq!(answer.to_string().contains(EMAIL), seen, "{who}: {answer}");
            let detail = &answer["data"]["webhooks_get_webhook_delivery"];
            assert_eq!(detail["event_name"], PERSONAL_EVENT, "{who}: {answer}");
            assert_eq!(detail["withheld"].is_null(), seen, "{who}: {answer}");
        }
        let path = format!("/api/v1/webhooks/deliveries/{personal}/redeliver");
        let again = app.post(&path).token("clerk").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
        assert!(!again.text().contains(EMAIL), "{}", again.text());
    })
    .await
    .unwrap();
}
