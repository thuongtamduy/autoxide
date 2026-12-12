//! Tool MCP bổ sung của `privacy`: mỗi tool gọi cùng service như REST. Kiểm đường đi đúng, thiếu permission, khác
//! khách, agent cần duyệt, phân trang — trên cả hai database.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, ALL, BOB, app, rest};

/// Gọi một tool, trả `structuredContent` (cả khi tool báo lỗi: có `code`).
async fn call(client: &autoxide_testkit::mcp::McpClient, name: &str, input: Value) -> Value {
    let name = format!("privacy.{name}");
    let result = client.call_tool(tool(&name, input)).await.unwrap();
    result.structured_content.unwrap_or(Value::Null)
}

/// Mã lỗi của lời gọi bị từ chối: tool bị ẩn (`Err`) hay trả lỗi có `code`.
async fn denied(client: &autoxide_testkit::mcp::McpClient, name: &str, input: Value) -> bool {
    let name = format!("privacy.{name}");
    match client.call_tool(tool(&name, input)).await {
        Err(_) => true,
        Ok(result) => result.is_error == Some(true),
    }
}

/// Mục đích, thông báo, đồng ý, bảng thời hạn.
#[tokio::test]
async fn tool_mcp_muc_dich_va_dong_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();

        let made = call(
            &dpo,
            "create_purpose",
            json!({"key": "offers", "name": "Offers", "notice": "We send offers. Controller: Example Co."}),
        )
        .await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let got = call(&ada, "get_purpose", json!({"id": id})).await;
        assert_eq!(got["data"]["key"], "offers");
        let renamed = call(&dpo, "update_purpose", json!({"id": id, "name": "Special offers"})).await;
        assert_eq!(renamed["data"]["name"], "Special offers");
        let published =
            call(&dpo, "publish_purpose_notice", json!({"id": id, "text": "Version two."})).await;
        assert_eq!(published["data"]["notice"]["version"], 2, "{published}");

        // Danh sách có phân trang như REST.
        let first = call(&ada, "list_purpose_notices", json!({"id": id, "limit": 1, "count": true})).await;
        assert_eq!(first["data"].as_array().unwrap().len(), 1);
        assert_eq!(first["pagination"]["total"], 2);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let second = call(&ada, "list_purpose_notices", json!({"id": id, "limit": 1, "cursor": cursor})).await;
        assert_eq!(second["data"][0]["version"], 1);
        let (_, rest_first) = rest(&app, "GET", &format!("/purposes/{id}/notices?limit=1"), "ada", None).await;
        assert_eq!(rest_first["data"], first["data"]);

        let rules = call(&ada, "list_privacy_rules", json!({"limit": 1})).await;
        assert!(rules["data"][0]["effective_from"].is_string());
        assert!(rules["pagination"].is_object());

        let set = call(&ada, "set_my_consent", json!({"purpose_id": id, "granted": true, "notice_version": 2})).await;
        assert_eq!(set["data"]["granted"], true);
        let mine = call(&ada, "list_my_consent_history", json!({})).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);

        let bob_id = Uuid::from_u128(BOB).to_string();
        let recorded = call(
            &dpo,
            "record_user_consent",
            json!({"user_id": bob_id, "purpose_id": id, "granted": true, "notice_version": 2, "channel": "paper", "evidence": "form-7"}),
        )
        .await;
        assert_eq!(recorded["data"]["channel"], "paper", "{recorded}");
        let states = call(&dpo, "list_user_consents", json!({"user_id": bob_id})).await;
        assert_eq!(states["data"][0]["granted"], true);
        let history = call(&dpo, "list_user_consent_history", json!({"user_id": bob_id})).await;
        assert_eq!(history["data"][0]["evidence"], "form-7", "{history}");
        let ada_id = Uuid::from_u128(ADA).to_string();
        let ada_states = call(&dpo, "list_user_consents", json!({"user_id": ada_id})).await;
        assert_eq!(ada_states["data"].as_array().unwrap().len(), 1);

        dpo.cancel().await.unwrap();
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Yêu cầu, sự cố, hồ sơ.
#[tokio::test]
async fn tool_mcp_yeu_cau_su_co_ho_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let ada = app.mcp("ada").await.unwrap();
        let bob = app.mcp("bob").await.unwrap();

        let mine = call(&ada, "submit_my_request", json!({"kind": "access"})).await;
        let id = mine["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(call(&ada, "get_my_request", json!({"id": id})).await["data"]["kind"], "access");
        // Yêu cầu của người khác: như không có.
        assert_eq!(call(&bob, "get_my_request", json!({"id": id})).await["code"], "privacy.request_not_found");

        let got = call(&dpo, "get_privacy_request", json!({"id": id})).await;
        assert_eq!(got["data"]["id"], id.as_str());
        let assignee = Uuid::from_u128(0xd90).to_string();
        let updated = call(&dpo, "update_privacy_request", json!({"id": id, "assignee_id": assignee, "responded": true})).await;
        assert_eq!(updated["data"]["status"], "in_progress", "{updated}");
        let extended = call(&dpo, "extend_privacy_request", json!({"id": id, "days": 5, "reason": "Complex request"})).await;
        assert!(extended["data"]["due_at"].is_string(), "{extended}");
        let again = call(&dpo, "extend_privacy_request", json!({"id": id, "days": 5, "reason": "Again"})).await;
        assert_eq!(again["code"], "privacy.request_already_extended");
        let exported = call(&dpo, "export_privacy_request_data", json!({"id": id})).await;
        assert!(exported["data"]["modules"].is_object(), "{exported}");

        let recorded = call(
            &dpo,
            "record_privacy_request",
            json!({"user_id": Uuid::from_u128(BOB).to_string(), "kind": "rectify", "details": "Fix my name", "channel": "paper"}),
        )
        .await;
        assert_eq!(recorded["data"]["kind"], "rectify", "{recorded}");

        let breach = call(
            &dpo,
            "record_breach",
            json!({"title": "Lost laptop", "description": "A laptop was lost.", "severity": "high", "contact": "dpo@example.com"}),
        )
        .await;
        let breach_id = breach["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(call(&dpo, "get_breach", json!({"id": breach_id})).await["data"]["title"], "Lost laptop");
        let changed = call(&dpo, "update_breach", json!({"id": breach_id, "status": "contained"})).await;
        assert_eq!(changed["data"]["status"], "contained", "{changed}");

        let dossier = call(&dpo, "create_dossier", json!({"kind": "processing_impact", "title": "Một"})).await;
        let dossier_id = dossier["data"]["id"].as_str().unwrap().to_owned();
        let got = call(&dpo, "get_dossier", json!({"id": dossier_id})).await;
        assert_eq!(got["data"]["title"], "Một", "{got}");

        for client in [dpo, ada, bob] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Thiếu permission hay chỉ có ở nhánh con: mọi tool cần quyền đều bị từ chối.
#[tokio::test]
async fn tool_mcp_thieu_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = Uuid::from_u128(1).to_string();
        let calls: Vec<(&str, Value)> = vec![
            ("create_purpose", json!({"key": "k", "name": "n", "notice": "t"})),
            ("update_purpose", json!({"id": id, "name": "n"})),
            ("publish_purpose_notice", json!({"id": id, "text": "t"})),
            ("list_user_consents", json!({"user_id": id})),
            ("list_user_consent_history", json!({"user_id": id})),
            ("record_user_consent", json!({"user_id": id, "purpose_id": id, "granted": true, "notice_version": 1, "channel": "paper"})),
            ("record_privacy_request", json!({"user_id": id, "kind": "access", "channel": "paper"})),
            ("get_privacy_request", json!({"id": id})),
            ("update_privacy_request", json!({"id": id, "responded": true})),
            ("extend_privacy_request", json!({"id": id, "days": 1, "reason": "r"})),
            ("export_privacy_request_data", json!({"id": id})),
            ("get_breach", json!({"id": id})),
            ("update_breach", json!({"id": id, "status": "closed"})),
            ("get_dossier", json!({"id": id})),
        ];
        // `ada` không có quyền nào; `branch` có đủ quyền nhưng chỉ ở nút nhánh, không ở gốc.
        for who in ["ada", "branch"] {
            let client = app.mcp(who).await.unwrap();
            for (name, input) in &calls {
                assert!(denied(&client, name, input.clone()).await, "{who} {name}");
            }
            client.cancel().await.unwrap();
        }
        // Chỉ có `privacy.requests.manage`: không xuất được dữ liệu.
        let clerk = app.mcp("clerk").await.unwrap();
        assert!(denied(&clerk, "export_privacy_request_data", json!({"id": id})).await);
        clerk.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hai khách: tool của khách này không thấy bản ghi của khách kia.
#[tokio::test]
async fn tool_mcp_cach_ly_giua_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant_dedicated("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .user_in("one", "ada-one", 0xada, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body =
            json!({"title": "Lost laptop", "description": "d", "severity": "low", "contact": "c"});
        let (_, breach) = rest(&app, "POST", "/breaches", "dpo-one", Some(body)).await;
        let breach = breach["data"]["id"].as_str().unwrap().to_owned();
        let (_, request) =
            rest(&app, "POST", "/me/requests", "ada-one", Some(json!({"kind": "access"}))).await;
        let request = request["data"]["id"].as_str().unwrap().to_owned();
        let purpose = {
            let body = json!({"key": "offers", "name": "n", "notice": "t"});
            let (_, made) = rest(&app, "POST", "/purposes", "dpo-one", Some(body)).await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let dossier = {
            let body = json!({"kind": "processing_impact", "title": "Một"});
            let (_, made) = rest(&app, "POST", "/dossiers", "dpo-one", Some(body)).await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };

        let two = app.mcp("dpo-two").await.unwrap();
        for (name, input, code) in [
            ("get_breach", json!({"id": breach}), "privacy.breach_not_found"),
            (
                "update_breach",
                json!({"id": breach, "severity": "high"}),
                "privacy.breach_not_found",
            ),
            ("get_privacy_request", json!({"id": request}), "privacy.request_not_found"),
            (
                "update_privacy_request",
                json!({"id": request, "responded": true}),
                "privacy.request_not_found",
            ),
            (
                "extend_privacy_request",
                json!({"id": request, "days": 1, "reason": "r"}),
                "privacy.request_not_found",
            ),
            ("export_privacy_request_data", json!({"id": request}), "privacy.request_not_found"),
            ("get_purpose", json!({"id": purpose}), "privacy.purpose_not_found"),
            ("update_purpose", json!({"id": purpose, "name": "x"}), "privacy.purpose_not_found"),
            ("list_purpose_notices", json!({"id": purpose}), "privacy.purpose_not_found"),
            ("get_dossier", json!({"id": dossier}), "privacy.dossier_not_found"),
        ] {
            assert_eq!(call(&two, name, input).await["code"], code, "{name}");
        }
        two.cancel().await.unwrap();
        let one = app.mcp("dpo-one").await.unwrap();
        assert_eq!(
            call(&one, "get_breach", json!({"id": breach})).await["data"]["id"],
            breach.as_str()
        );
        one.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// AI agent: xuất dữ liệu chủ thể cần người duyệt — tool bị từ chối `approval_required`, như REST (202); các lệnh ghi
/// khác của tool mới không cần duyệt, như REST.
#[tokio::test]
async fn tool_mcp_agent_xuat_du_lieu_can_duyet() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(0x70b0), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0x70))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("ada", ADA, &[])
            .user("dpo", 0xd90, &ALL)
            .principal("robot", robot)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (_, request) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let id = request["data"]["id"].as_str().unwrap().to_owned();

        let agent = app.mcp("robot").await.unwrap();
        let refused = call(&agent, "export_privacy_request_data", json!({"id": id})).await;
        assert_eq!(refused["code"], "approval_required");
        let answer = app
            .post(&format!("/api/v1/privacy/requests/{id}/export"))
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), autoxide_testkit::http::StatusCode::ACCEPTED);
        // Không cần duyệt: đọc và gia hạn.
        let got = call(&agent, "get_privacy_request", json!({"id": id})).await;
        assert_eq!(got["data"]["id"], id.as_str());
        let extended = call(
            &agent,
            "extend_privacy_request",
            json!({"id": id, "days": 3, "reason": "More time"}),
        )
        .await;
        assert!(extended["data"]["due_at"].is_string(), "{extended}");
        agent.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
