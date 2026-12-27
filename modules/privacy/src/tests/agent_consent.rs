//! AI agent ghi "đồng ý" thay một người thì phải có người duyệt — như nhau ở REST, GraphQL, MCP, và sổ đồng ý ghi rõ agent nào,
//! ai duyệt. Rút đồng ý không bao giờ chờ. Người tự làm thì không đổi. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

/// Chủ của key agent `robot`.
const OWNER: u128 = 0x70b0;
const ROBOT_KEY: u128 = 0x70;
const EVE: u128 = 0xe7e;
/// Key agent của chính `ada`.
const HELPER_KEY: u128 = 0x71;

pub(super) async fn agents(test: &TestDatabase) -> TestApp {
    let agent = |user: u128, key: u128, permissions: &[&str]| {
        Principal::new(Uuid::from_u128(user), permissions.iter().map(|name| (*name).to_owned()))
            .via_api_key(Uuid::from_u128(key))
            .with_actor_kind(ActorKind::Agent)
    };
    TestApp::builder(test)
        .user("ada", ADA, &[])
        .user("bob", BOB, &[])
        .user("eve", EVE, &[])
        .user("dpo", DPO, &ALL)
        .principal("robot", agent(OWNER, ROBOT_KEY, &ALL))
        .principal("helper", agent(ADA, HELPER_KEY, &[]))
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// `PUT /api/v1/privacy{path}` của agent, với khoá idempotency `key` và (nếu có) lượt duyệt `approval`.
pub(super) async fn put(
    app: &TestApp,
    who: &str,
    path: &str,
    body: &Value,
    key: &str,
    approval: Option<&str>,
) -> TestResponse {
    let mut request = app
        .request(Method::PUT, &format!("/api/v1/privacy{path}"))
        .token(who)
        .header("Idempotency-Key", key);
    if let Some(approval) = approval {
        request = request.header("Autoxide-Approval", approval);
    }
    request.json(body.clone()).send().await.unwrap()
}

pub(super) async fn decide(app: &TestApp, who: &str, approval: &str) -> TestResponse {
    let path = format!("/api/v1/kernel/approvals/{approval}/approve");
    app.post(&path).token(who).send().await.unwrap()
}

/// Số yêu cầu duyệt `who` thấy.
async fn asked(app: &TestApp, who: &str) -> usize {
    let answer = app.get("/api/v1/kernel/approvals").token(who).send().await.unwrap();
    answer.json()["data"].as_array().unwrap().len()
}

pub(super) async fn history(app: &TestApp, user: u128) -> Vec<Value> {
    let path = format!("/users/{}/consents/history", Uuid::from_u128(user));
    let (status, body) = rest(app, "GET", &path, "dpo", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].as_array().unwrap().clone()
}

pub(super) fn paper(granted: bool) -> Value {
    json!({"granted": granted, "notice_version": 1, "channel": "paper", "evidence": "form-7"})
}

/// Agent xin (202, chưa ghi gì), người có quyền duyệt, agent gửi lại đúng lệnh: ghi, kèm agent và người duyệt; một lượt duyệt
/// một lần; đổi lệnh thì lượt duyệt không dùng được. Rút: chạy ngay. Chủ thể thấy có agent và người duyệt, không thấy là ai.
#[tokio::test]
async fn rest_dong_y_cua_agent_cho_duyet_rut_thi_khong() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(BOB));
        let key = Uuid::now_v7().to_string();

        let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
        assert_eq!(waiting.status_code(), StatusCode::ACCEPTED, "{}", waiting.text());
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        assert!(history(&app, BOB).await.is_empty(), "chưa ghi gì");
        let early = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
        assert_eq!(early.json()["code"], "kernel.approval_invalid", "chưa ai duyệt");
        assert_ne!(decide(&app, "bob", &approval).await.status_code(), StatusCode::OK);
        let decided = decide(&app, "dpo", &approval).await;
        assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
        let other = json!({"granted": true, "notice_version": 1, "channel": "call"});
        let swapped = put(&app, "robot", &path, &other, &key, Some(&approval)).await;
        assert_eq!(swapped.json()["code"], "kernel.approval_invalid", "lệnh khác");
        let done = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        assert_eq!(done.json()["data"]["granted"], true);

        let entries = history(&app, BOB).await;
        assert_eq!(entries.len(), 1);
        let (robot, owner) = (Uuid::from_u128(ROBOT_KEY), Uuid::from_u128(OWNER));
        let agent = json!({
            "credential_id": robot, "approval_id": approval, "approved_by": Uuid::from_u128(DPO),
        });
        assert_eq!(entries[0]["agent"], agent);
        assert_eq!(entries[0]["recorded_by"], json!(owner));
        // Event (nhật ký kiểm toán, webhook) mang cùng điều đó.
        let sql = "SELECT payload FROM privacy_events WHERE name = 'privacy.consent_recorded'";
        let payloads: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let payload: Value = serde_json::from_str(&payloads[0].0).unwrap();
        assert_eq!(payload["after"]["agent"], agent, "{payload}");
        // Chính người đó đọc: có agent ghi, không nêu nhân sự.
        let (_, own) = rest(&app, "GET", "/me/consents/history", "bob", None).await;
        assert_eq!(
            own["data"][0]["agent"],
            json!({"credential_id": null, "approval_id": null, "approved_by": null})
        );
        assert!(own["data"][0]["recorded_by"].is_null(), "{own}");

        // Một lượt duyệt một lần.
        let fresh = Uuid::now_v7().to_string();
        let again = put(&app, "robot", &path, &paper(true), &fresh, Some(&approval)).await;
        assert_eq!(again.json()["code"], "kernel.approval_invalid");

        // Rút: ngay, không yêu cầu duyệt nào; dòng sổ vẫn nêu agent.
        let before = asked(&app, "dpo").await;
        let out = put(&app, "robot", &path, &paper(false), &Uuid::now_v7().to_string(), None).await;
        assert_eq!(out.status_code(), StatusCode::OK, "{}", out.text());
        assert_eq!(out.json()["data"]["granted"], false);
        assert_eq!(asked(&app, "dpo").await, before);
        assert_eq!(
            history(&app, BOB).await[0]["agent"],
            json!({"credential_id": robot, "approval_id": null, "approved_by": null})
        );

        // Nhân sự tự ghi: như trước, không nêu agent.
        let (status, body) = rest(&app, "PUT", &path, "dpo", Some(paper(true))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(history(&app, BOB).await[0]["agent"].is_null());
    })
    .await
    .unwrap();
}

/// Thân không nói rõ `granted: false` (chuỗi, thiếu, lặp khoá) không lọt qua bước duyệt mà thành đồng ý.
#[tokio::test]
async fn than_mo_ho_khong_lot_qua_buoc_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/privacy/users/{}/consents/{purpose}", Uuid::from_u128(BOB));
        for body in [
            r#"{"granted": "false", "notice_version": 1, "channel": "paper"}"#,
            r#"{"notice_version": 1, "channel": "paper"}"#,
            r#"{"granted": false, "granted": true, "notice_version": 1, "channel": "paper"}"#,
            r#"{"granted": true, "granted": false, "notice_version": 1, "channel": "paper"}"#,
        ] {
            app.request(Method::PUT, &path)
                .token("robot")
                .header("Idempotency-Key", &Uuid::now_v7().to_string())
                .header("Content-Type", "application/json")
                .bytes(body)
                .send()
                .await
                .unwrap();
            let granted = history(&app, BOB).await.iter().any(|entry| entry["granted"] == true);
            assert!(!granted, "{body}");
        }
    })
    .await
    .unwrap();
}

/// MCP không ghi "đồng ý" cho ai: agent nhận `approval_required`, credential của người qua MCP cũng bị chặn. Rút thì ghi ngay.
#[tokio::test]
async fn mcp_chi_ghi_lan_rut() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let bob = Uuid::from_u128(BOB);
        let calls = |granted: bool| {
            [
                (
                    "privacy.record_user_consent",
                    json!({"user_id": bob, "purpose_id": purpose, "granted": granted,
                           "notice_version": 1, "channel": "paper"}),
                ),
                (
                    "privacy.set_my_consent",
                    json!({"purpose_id": purpose, "granted": granted, "notice_version": 1}),
                ),
            ]
        };
        for (who, code) in
            [("robot", "approval_required"), ("dpo", "privacy.consent_approval_required")]
        {
            let mcp = app.mcp(who).await.unwrap();
            for (name, input) in calls(true) {
                let refused = mcp.call_tool(tool(name, input)).await.unwrap();
                assert_eq!(refused.is_error, Some(true), "{who} {name}");
                assert_eq!(refused.structured_content.unwrap()["code"], code, "{who} {name}");
            }
            assert!(history(&app, BOB).await.iter().all(|entry| entry["granted"] == false));
            for (name, input) in calls(false) {
                let done = mcp.call_tool(tool(name, input)).await.unwrap();
                let done = done.structured_content.unwrap();
                assert_eq!(done["data"]["granted"], false, "{who} {name}: {done}");
            }
            mcp.cancel().await.unwrap();
        }
        assert_eq!(history(&app, BOB).await.len(), 2);
        assert_eq!(asked(&app, "dpo").await, 0);
    })
    .await
    .unwrap();
}

/// GraphQL chạy chính handler REST: cùng bước duyệt, cùng dòng sổ; rút thì ghi ngay.
#[tokio::test]
async fn graphql_cung_quy_tac() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let command = "mutation($user: ID!, $purpose: ID!, $granted: Boolean!, $key: String, $approval: ID) { \
             privacy_record_user_consent(user_id: $user, purpose_id: $purpose, idempotency_key: $key, \
             approval: $approval, input: {granted: $granted, notice_version: 1, channel: \"paper\"}) { granted } }";
        let run = async |granted: bool, key: &str, approval: Option<&str>| -> Value {
            let variables = json!({
                "user": Uuid::from_u128(BOB), "purpose": purpose, "granted": granted, "key": key,
                "approval": approval,
            });
            app.post("/api/v1/graphql")
                .token("robot")
                .without_idempotency_key()
                .json(json!({"query": command, "variables": variables}))
                .send()
                .await
                .unwrap()
                .json()
        };
        let key = Uuid::now_v7().to_string();
        let waiting = run(true, &key, None).await;
        let extensions = &waiting["errors"][0]["extensions"];
        assert_eq!(extensions["code"], "approval_required", "{waiting}");
        let approval = extensions["approval"]["id"].as_str().unwrap().to_owned();
        assert!(history(&app, BOB).await.is_empty());
        assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
        let done = run(true, &key, Some(&approval)).await;
        assert_eq!(done["data"]["privacy_record_user_consent"]["granted"], true, "{done}");
        let entry = history(&app, BOB).await.remove(0);
        assert_eq!(entry["agent"]["approval_id"], approval.as_str());
        assert_eq!(entry["agent"]["approved_by"], json!(Uuid::from_u128(DPO)));
        let out = run(false, &Uuid::now_v7().to_string(), None).await;
        assert_eq!(out["data"]["privacy_record_user_consent"]["granted"], false, "{out}");
    })
    .await
    .unwrap();
}

/// Agent của chính người đó trả lời thay họ: chủ agent duyệt trong phiên của mình; người khác, kể cả nhân sự, không duyệt
/// được. Người đó tự trả lời thì ghi ngay.
#[tokio::test]
async fn agent_cua_minh_thi_chinh_minh_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let path = format!("/me/consents/{purpose}");
        let body = json!({"granted": true, "notice_version": 1});
        let key = Uuid::now_v7().to_string();
        let waiting = put(&app, "helper", &path, &body, &key, None).await;
        assert_eq!(waiting.status_code(), StatusCode::ACCEPTED, "{}", waiting.text());
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_ne!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
        assert_eq!(decide(&app, "ada", &approval).await.status_code(), StatusCode::OK);
        let done = put(&app, "helper", &path, &body, &key, Some(&approval)).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        let (_, own) = rest(&app, "GET", "/me/consents/history", "ada", None).await;
        assert_eq!(
            own["data"][0]["agent"],
            json!({"credential_id": Uuid::from_u128(HELPER_KEY), "approval_id": approval,
                   "approved_by": Uuid::from_u128(ADA)}),
            "agent và lần duyệt của chính họ thì nêu đủ"
        );
        let out = json!({"granted": false, "notice_version": 1});
        let out = put(&app, "helper", &path, &out, &Uuid::now_v7().to_string(), None).await;
        assert_eq!(out.status_code(), StatusCode::OK, "{}", out.text());
        let (status, body) = rest(&app, "PUT", &path, "ada", Some(body)).await;
        assert_eq!((status, &body["data"]["granted"]), (StatusCode::OK, &json!(true)));
    })
    .await
    .unwrap();
}

/// Người đó rút, hay phản đối, trong lúc yêu cầu của agent chờ duyệt: lượt duyệt không ghi đè ý chí mới hơn.
#[tokio::test]
async fn rut_hay_phan_doi_sau_luc_xin_thi_khong_ghi() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let own = format!("/me/consents/{purpose}");
        let withdraw = ("PUT", own.as_str(), json!({"granted": false, "notice_version": 1}));
        let object = ("POST", "/me/requests", json!({"kind": "object", "purpose_id": purpose}));
        // Yêu cầu rút không nêu mục đích, còn đang mở: sổ chưa có dòng rút nào.
        let ask = ("POST", "/me/requests", json!({"kind": "withdraw_consent"}));
        for (who, id, (method, uri, body)) in
            [("ada", ADA, withdraw), ("bob", BOB, object), ("eve", EVE, ask)]
        {
            let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(id));
            let key = Uuid::now_v7().to_string();
            let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
            let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
            let (status, answer) = rest(&app, method, uri, who, Some(body)).await;
            assert!(status.is_success(), "{answer}");
            // Bị từ chối trong lúc chờ duyệt: vẫn là lời của chính họ sau lúc agent xin.
            if who == "eve" {
                let uri = format!("/requests/{}/close", answer["data"]["id"].as_str().unwrap());
                let close = json!({"outcome": "rejected", "resolution": "Needed by law.",
                                   "refusal_basis": "contract"});
                let (status, closed) = rest(&app, "POST", &uri, "dpo", Some(close)).await;
                assert_eq!(status, StatusCode::OK, "{closed}");
            }
            assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
            let late = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
            assert_eq!(late.status_code(), StatusCode::CONFLICT, "{}", late.text());
            assert_eq!(late.json()["code"], "privacy.refused_since_asked", "{who}");
            assert!(history(&app, id).await.iter().all(|entry| entry["granted"] == false), "{who}");
            let (_, states) = rest(&app, "GET", "/me/consents", who, None).await;
            let granted = |state: &Value| state["granted"] == true;
            assert!(!states["data"].as_array().unwrap().iter().any(granted), "{states}");
        }
        // Yêu cầu rút còn mở từ TRƯỚC lúc agent xin: cũng chặn.
        let ask = json!({"kind": "withdraw_consent", "purpose_id": purpose});
        let (status, answer) = rest(&app, "POST", "/me/requests", "helper", Some(ask)).await;
        assert!(status.is_success(), "{answer}");
        let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(ADA));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let key = Uuid::now_v7().to_string();
        let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
        let late = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
        assert_eq!(late.json()["code"], "privacy.refused_since_asked");
    })
    .await
    .unwrap();
}

/// Yêu cầu rút không nêu mục đích, gửi trước lúc agent xin, được đóng `completed` trong lúc chờ duyệt: người đó chưa từng trả lời
/// mục đích này nên sổ không có dòng rút nào, lượt duyệt vẫn không được ghi. Agent xin SAU khi đã đóng thì ghi được.
#[tokio::test]
async fn dong_yeu_cau_rut_sau_luc_xin_van_chan() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let ask = json!({"kind": "withdraw_consent"});
        let (status, asked) = rest(&app, "POST", "/me/requests", "bob", Some(ask)).await;
        assert!(status.is_success(), "{asked}");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(BOB));
        let key = Uuid::now_v7().to_string();
        let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/requests/{}/close", asked["data"]["id"].as_str().unwrap());
        let close = json!({"outcome": "completed", "resolution": "Done."});
        let (status, closed) = rest(&app, "POST", &uri, "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert!(history(&app, BOB).await.is_empty(), "không có đồng ý nào để rút");
        assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
        let late = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
        assert_eq!(late.json()["code"], "privacy.refused_since_asked", "{}", late.text());
        assert!(history(&app, BOB).await.is_empty());

        // Quá biên lệch giờ (`consent::CLOCK_SKEW`): lời rút chắc chắn là trước lúc xin.
        test.clock().advance(autoxide_kernel::time::Duration::from_mins(6));
        let key = Uuid::now_v7().to_string();
        let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
        let done = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
    })
    .await
    .unwrap();
}

/// Chủ thể không có tài khoản, và cha mẹ đồng ý thay trẻ em: agent cũng phải chờ duyệt.
#[tokio::test]
async fn chu_the_khong_tai_khoan_va_nguoi_giam_ho_cung_cho_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let guest = json!({"kind": "email", "value": "guest@example.com"});
        let (status, subject) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(guest)).await;
        assert_eq!(status, StatusCode::OK, "{subject}");
        let id = subject["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/subjects/{id}/consents/{purpose}");
        let birth = json!({"birth_date": super::born_years_ago(5)});
        let uri = format!("/subjects/{id}/birth-date");
        let (status, body) = rest(&app, "PUT", &uri, "dpo", Some(birth)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut guardian = paper(true);
        guardian["guardian"] = json!({"relation": "parent", "name": "Parent"});
        for body in [paper(true), guardian] {
            let key = Uuid::now_v7().to_string();
            let waiting = put(&app, "robot", &path, &body, &key, None).await;
            assert_eq!(waiting.status_code(), StatusCode::ACCEPTED, "{}", waiting.text());
            let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
            assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
            let done = put(&app, "robot", &path, &body, &key, Some(&approval)).await;
            assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
            let uri = format!("/subjects/{id}/consents/history");
            let (_, entries) = rest(&app, "GET", &uri, "dpo", None).await;
            assert_eq!(entries["data"][0]["agent"]["approval_id"], approval.as_str(), "{entries}");
        }
        let out = put(&app, "robot", &path, &paper(false), &Uuid::now_v7().to_string(), None).await;
        assert_eq!(out.status_code(), StatusCode::OK, "{}", out.text());
        let mcp = app.mcp("robot").await.unwrap();
        let input = json!({"id": id, "purpose_id": purpose, "granted": true, "notice_version": 1,
                           "channel": "paper"});
        let refused = mcp.call_tool(tool("privacy.record_subject_consent", input)).await.unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "approval_required");
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bấm link rút khi không còn gì để rút (chưa từng trả lời, hay đã rút) sau lúc agent xin: lượt duyệt cũng không ghi được.
/// Bấm lại không thêm dòng sổ.
#[tokio::test]
async fn bam_link_rut_sau_luc_xin_thi_khong_ghi() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let bob = Uuid::from_u128(BOB);
        let uri = format!("/subjects/{bob}/withdrawal-token?purpose_id={purpose}");
        let (_, token) = rest(&app, "GET", &uri, "dpo", None).await;
        let token = json!({"token": token["data"]["token"]});
        let path = format!("/users/{bob}/consents/{purpose}");
        for round in ["chưa từng trả lời", "đã rút"] {
            test.clock().advance(autoxide_kernel::time::Duration::from_mins(6));
            let key = Uuid::now_v7().to_string();
            let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
            let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
            assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
            for _ in 0..2 {
                let link = "/api/v1/privacy/withdrawals";
                let answer = app.post(link).json(token.clone()).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            }
            assert_eq!(history(&app, BOB).await.len(), 1, "{round}");
            let late = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
            assert_eq!(late.json()["code"], "privacy.refused_since_asked", "{round}");
        }
    })
    .await
    .unwrap();
}

/// Phản đối và lượt duyệt chạy CÙNG LÚC, nhiều vòng: ai commit trước cũng vậy, cuối cùng đồng ý không có hiệu lực.
#[tokio::test]
async fn phan_doi_dong_thoi_voi_luot_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        for round in 0..6 {
            let key_name = format!("offers.{round}");
            let purpose = purpose(&app, &key_name).await["id"].as_str().unwrap().to_owned();
            let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(BOB));
            let key = Uuid::now_v7().to_string();
            let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
            let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
            assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
            let object = json!({"kind": "object", "purpose_id": purpose});
            let body = paper(true);
            let (run, (status, answer)) = tokio::join!(
                put(&app, "robot", &path, &body, &key, Some(&approval)),
                rest(&app, "POST", "/me/requests", "bob", Some(object)),
            );
            assert!(status.is_success(), "{answer}");
            let ran = run.status_code();
            assert!(ran == StatusCode::OK || ran == StatusCode::CONFLICT, "{}", run.text());
            let (_, states) = rest(&app, "GET", "/me/consents", "bob", None).await;
            let effective = |state: &Value| state["effective"] == true;
            assert!(!states["data"].as_array().unwrap().iter().any(effective), "{round}: {states}");
        }
    })
    .await
    .unwrap();
}
