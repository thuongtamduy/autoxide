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

        // MCP chỉ ghi lần rút (`agent_consent.rs`): đồng ý đi qua REST.
        let set = call(&ada, "set_my_consent", json!({"purpose_id": id, "granted": false, "notice_version": 2})).await;
        assert_eq!(set["data"]["granted"], false, "{set}");
        let mine = call(&ada, "list_my_consent_history", json!({})).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);

        let bob_id = Uuid::from_u128(BOB).to_string();
        let recorded = call(
            &dpo,
            "record_user_consent",
            json!({"user_id": bob_id, "purpose_id": id, "granted": false, "notice_version": 2, "channel": "paper", "evidence": "form-7"}),
        )
        .await;
        assert_eq!(recorded["data"]["channel"], "paper", "{recorded}");
        let states = call(&dpo, "list_user_consents", json!({"user_id": bob_id})).await;
        assert_eq!(states["data"][0]["granted"], false);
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

/// Kết quả một lời gọi bị từ chối: `code` của lỗi tool, hay chữ "hidden" khi tool không hiện với người gọi.
async fn outcome(client: &autoxide_testkit::mcp::McpClient, name: &str, input: Value) -> String {
    let name = format!("privacy.{name}");
    match client.call_tool(tool(&name, input)).await {
        Err(_) => "hidden".to_owned(),
        Ok(result) => match result.structured_content {
            Some(body) if result.is_error == Some(true) => {
                body["code"].as_str().unwrap_or("?").to_owned()
            }
            _ => "ok".to_owned(),
        },
    }
}

/// Thiếu permission hay chỉ có ở nhánh con: mọi tool cần quyền bị từ chối, với bản ghi có thật.
#[tokio::test]
async fn tool_mcp_thieu_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = super::purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let (_, request) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let request = request["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"title": "Lost", "description": "d", "severity": "low", "contact": "c"});
        let (_, breach) = rest(&app, "POST", "/breaches", "dpo", Some(body)).await;
        let breach = breach["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"kind": "processing_impact", "title": "Một"});
        let (_, dossier) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let dossier = dossier["data"]["id"].as_str().unwrap().to_owned();
        let bob = Uuid::from_u128(BOB).to_string();
        let calls: Vec<(&str, Value)> = vec![
            ("create_purpose", json!({"key": "k", "name": "n", "notice": "t"})),
            ("update_purpose", json!({"id": purpose, "name": "n"})),
            ("publish_purpose_notice", json!({"id": purpose, "text": "t"})),
            ("list_user_consents", json!({"user_id": bob})),
            ("list_user_consent_history", json!({"user_id": bob})),
            ("record_user_consent", json!({"user_id": bob, "purpose_id": purpose, "granted": true, "notice_version": 1, "channel": "paper"})),
            ("record_privacy_request", json!({"user_id": bob, "kind": "access", "channel": "paper"})),
            ("get_privacy_request", json!({"id": request})),
            ("update_privacy_request", json!({"id": request, "responded": true})),
            ("extend_privacy_request", json!({"id": request, "days": 1, "reason": "r"})),
            ("export_privacy_request_data", json!({"id": request})),
            ("get_breach", json!({"id": breach})),
            ("update_breach", json!({"id": breach, "status": "contained"})),
            ("get_dossier", json!({"id": dossier})),
        ];
        // `ada` không có quyền nào; `branch` có đủ quyền nhưng chỉ ở nút nhánh, không ở gốc.
        for who in ["ada", "branch"] {
            let client = app.mcp(who).await.unwrap();
            for (name, input) in &calls {
                let got = outcome(&client, name, input.clone()).await;
                // Không có permission: tool không hiện (như REST `permission_denied`). Chỉ có ở nhánh: service từ
                // chối `org_out_of_scope`; đọc một yêu cầu thì thấy như không có (như REST).
                let want = match (who, *name) {
                    ("ada", _) => "hidden",
                    (_, "get_privacy_request") => "privacy.request_not_found",
                    _ => "org_out_of_scope",
                };
                assert_eq!(got, want, "{who} {name}");
            }
            client.cancel().await.unwrap();
        }
        // `half`: xử lý yêu cầu ở gốc, nhưng quyền xuất chỉ ở nhánh.
        let half = app.mcp("half").await.unwrap();
        let got = outcome(&half, "export_privacy_request_data", json!({"id": request})).await;
        assert_eq!(got, "org_out_of_scope");
        half.cancel().await.unwrap();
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

/// Hai khách CHUNG một database: lọc `tenant_id` của tool, không nhờ database riêng.
#[tokio::test]
async fn tool_mcp_cach_ly_khach_chung_database() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .user_in("one", "ada-one", 0xada, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ada = Uuid::from_u128(ADA).to_string();
        let body = json!({"key": "offers", "name": "n", "notice": "t"});
        let (_, purpose) = rest(&app, "POST", "/purposes", "dpo-one", Some(body)).await;
        let purpose = purpose["data"]["id"].as_str().unwrap().to_owned();
        let consent = json!({"granted": true, "notice_version": 1});
        rest(&app, "PUT", &format!("/me/consents/{purpose}"), "ada-one", Some(consent)).await;
        let (_, request) =
            rest(&app, "POST", "/me/requests", "ada-one", Some(json!({"kind": "access"}))).await;
        let request = request["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"title": "Lost", "description": "d", "severity": "low", "contact": "c"});
        let (_, breach) = rest(&app, "POST", "/breaches", "dpo-one", Some(body)).await;
        let breach = breach["data"]["id"].as_str().unwrap().to_owned();

        let two = app.mcp("dpo-two").await.unwrap();
        // Cùng người dùng `ada`, hỏi ở khách `two`: không có dòng nào.
        for name in ["list_user_consents", "list_user_consent_history"] {
            let got = call(&two, name, json!({"user_id": ada})).await;
            assert_eq!(got["data"], json!([]), "{name}");
        }
        assert_eq!(
            call(&two, "get_privacy_request", json!({"id": request})).await["code"],
            "privacy.request_not_found"
        );
        assert_eq!(
            call(&two, "get_breach", json!({"id": breach})).await["code"],
            "privacy.breach_not_found"
        );
        assert_eq!(
            call(&two, "get_purpose", json!({"id": purpose})).await["code"],
            "privacy.purpose_not_found"
        );
        two.cancel().await.unwrap();
        // Khách `one` vẫn thấy.
        let one = app.mcp("dpo-one").await.unwrap();
        let got = call(&one, "list_user_consents", json!({"user_id": ada})).await;
        assert_eq!(got["data"].as_array().unwrap().len(), 1);
        one.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Xuất dữ liệu chủ thể mang `Cache-Control: no-store`: lớp idempotency (module `idempotency`, có test riêng cho
/// `409 idempotency_result_not_kept`) không lưu bản trả lời có dữ liệu cá nhân vào database.
#[tokio::test]
async fn xuat_du_lieu_khong_cho_luu_ban_tra_loi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, request) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let id = request["data"]["id"].as_str().unwrap().to_owned();
        let answer = app
            .post(&format!("/api/v1/privacy/requests/{id}/export"))
            .token("dpo")
            .json(json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            answer.status_code(),
            autoxide_testkit::http::StatusCode::OK,
            "{}",
            answer.text()
        );
        assert_eq!(answer.header("cache-control"), "no-store");
    })
    .await
    .unwrap();
}

/// Một phiên bản thông báo của mục đích, và người dùng tự khai ngày sinh của mình (cùng service như REST).
#[tokio::test]
async fn tool_mcp_thong_bao_theo_phien_ban_va_ngay_sinh_cua_minh() {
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
        let notice = call(&ada, "get_purpose_notice", json!({"id": id, "version": 1})).await;
        assert_eq!(notice["data"]["version"], 1, "{notice}");
        assert!(notice["data"]["text"].as_str().unwrap().contains("We send offers"), "{notice}");
        let missing = call(&ada, "get_purpose_notice", json!({"id": id, "version": 9})).await;
        assert!(missing["code"].is_string(), "{missing}");

        let set = call(&ada, "set_own_birth_date", json!({"birth_date": "1990-01-01"})).await;
        assert_eq!(set["data"]["birth_date"], "1990-01-01", "{set}");
        // Cùng ngày: không đổi gì; ngày khác: từ chối.
        let again = call(&ada, "set_own_birth_date", json!({"birth_date": "1990-01-01"})).await;
        assert_eq!(again["data"]["birth_date"], "1990-01-01", "{again}");
        let other = call(&ada, "set_own_birth_date", json!({"birth_date": "1991-02-02"})).await;
        assert!(other["code"].is_string(), "{other}");
    })
    .await
    .unwrap();
}
