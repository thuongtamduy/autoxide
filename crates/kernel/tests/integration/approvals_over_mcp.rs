//! Tool khai `requires_approval_over_mcp`: mọi lệnh qua MCP chờ người duyệt, ai đăng nhập cũng vậy; lời gọi đầu tự tạo yêu
//! cầu, duyệt ở ngoài MCP, gọi lại đúng lệnh thì chạy một lần trong phần quyền chung của người gọi và người duyệt. Tool không
//! khai thì như cũ. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{
    ActorKind, Grant, Permission, Principal, Risk, Scope, ScopedPermission,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const ACT: &str = "lever.act";
const LEVER_ACT: Permission = ScopedPermission::new(ACT, "Act on what you reach.").permission();
const LEVER_EXTRA: Permission = Permission::new("lever.extra", "Something more.");
const LEVER_DROP: Permission =
    Permission::new("lever.drop", "Drop it.").with_risk(Risk::Destructive);
const PENDING: &str = "kernel.approval_pending";

/// Người gọi mà thân tool thấy ở từng lần chạy thật.
type Ran = Arc<Mutex<Vec<Principal>>>;

#[derive(
    Debug, serde::Deserialize, autoxide_kernel::http::Validate, autoxide_kernel::http::Schema,
)]
#[serde(deny_unknown_fields)]
struct PullInput {
    /// How far.
    distance: i64,
    /// Why.
    #[serde(default)]
    note: Option<String>,
    /// Given or withdrawn.
    #[serde(default)]
    granted: Option<bool>,
}

#[derive(
    Debug, serde::Deserialize, autoxide_kernel::http::Validate, autoxide_kernel::http::Schema,
)]
#[serde(deny_unknown_fields)]
struct EditInput {
    /// The version you read.
    #[serde(default)]
    version: Option<String>,
}

/// Pull the lever; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/pull",
    permission = "lever.act",
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn pull() -> String {
    "done".to_owned()
}

struct Lever(Ran);

impl Lever {
    fn pulls(&self, name: &'static str) -> Tool {
        let ran = self.0.clone();
        Tool::new(name, "Pull.", move |_: TenantContext, who: Principal, input: PullInput| {
            let ran = ran.clone();
            async move {
                let _ = (input.note, input.granted);
                // Handler đòi thêm một quyền mà tool không khai: xét trên phần quyền chung.
                if input.distance == 99 {
                    who.require(&LEVER_EXTRA)?;
                }
                if input.distance == 77 {
                    who.require_fresh(&LEVER_DROP)?;
                }
                ran.lock().unwrap().push(who);
                Ok::<_, Error>(input.distance)
            }
        })
        .requires(LEVER_ACT)
    }
}

impl Module for Lever {
    fn manifest(&self) -> Manifest {
        Manifest::new("lever", "").permissions([LEVER_ACT, LEVER_EXTRA, LEVER_DROP])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![pull])?;
        let own = self.0.clone();
        // Phiên bản hiện tại của "bản ghi": micro giây 17.
        let edit = |_: TenantContext, _: Principal, input: EditInput| async move {
            let sent = autoxide_kernel::version::expected(input.version.as_deref())?;
            let now = autoxide_kernel::version::expected(Some("17"))?.unwrap();
            autoxide_kernel::version::require(now, sent)?;
            Ok::<_, Error>(true)
        };
        context.tools(vec![
            self.pulls("pull").requires_approval_over_mcp(),
            self.pulls("agent_only").requires_approval_for_agent(),
            self.pulls("free"),
            self.pulls("consent")
                .requires_approval_over_mcp()
                .requires_approval_for_agent_unless("granted", false),
            Tool::new("own", "Yours.", move |_: TenantContext, who: Principal, _: NoInput| {
                let own = own.clone();
                async move {
                    own.lock().unwrap().push(who);
                    Ok::<_, Error>(true)
                }
            })
            .for_any_signed_in()
            .requires_approval_over_mcp(),
            Tool::new("edit", "Edit.", edit).requires(LEVER_ACT).requires_approval_over_mcp(),
        ])
    }
}

fn person(id: u128, names: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(id), names.iter().map(|name| (*name).to_owned()))
}

async fn app(test: &TestDatabase) -> (TestApp, Ran) {
    let ran = Ran::default();
    let app = TestApp::builder(test)
        .principal("ada", person(9, &[ACT]))
        .principal("key", person(9, &[ACT]).via_api_key(Uuid::from_u128(20)))
        .principal(
            "service",
            person(8, &[ACT]).via_api_key(Uuid::from_u128(21)).with_actor_kind(ActorKind::Service),
        )
        .principal(
            "agent",
            person(7, &[ACT]).via_api_key(Uuid::from_u128(22)).with_actor_kind(ActorKind::Agent),
        )
        .principal("boss", person(1, &[ACT, "lever.extra", "lever.drop"]))
        .principal("stranger", person(2, &["lever.extra"]))
        .module(Lever(ran.clone()))
        .build()
        .await
        .unwrap();
    (app, ran)
}

/// Gọi tool qua `/mcp`: `Ok` là kết quả, `Err` là thân lỗi.
async fn call(app: &TestApp, who: &str, name: &str, input: Value) -> Result<Value, Value> {
    let client = app.mcp(who).await.unwrap();
    let answer = client.call_tool(tool(name, input)).await.unwrap();
    let body = answer.structured_content.unwrap();
    if answer.is_error == Some(true) { Err(body) } else { Ok(body["data"].clone()) }
}

/// Lời gọi phải chờ: id của yêu cầu.
async fn asked(app: &TestApp, who: &str, name: &str, input: Value) -> String {
    let body = call(app, who, name, input).await.unwrap_err();
    assert_eq!(body["code"], PENDING, "{who} {name}: {body}");
    assert_eq!(body["approval"]["status"], "pending", "{body}");
    body["approval"]["id"].as_str().unwrap().to_owned()
}

async fn approve(app: &TestApp, who: &str, id: &str) -> Value {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    app.post(&path).token(who).send().await.unwrap().json()
}

async fn approved(app: &TestApp, who: &str, id: &str) {
    let answer = approve(app, who, id).await;
    assert_eq!(answer["data"]["status"], "approved", "{answer}");
}

#[tokio::test]
async fn moi_loi_goi_mcp_cho_duyet_con_tool_khong_khai_nhu_cu() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        for who in ["ada", "key", "service", "agent"] {
            asked(&app, who, "lever.pull", json!({"distance": 1})).await;
        }
        assert!(ran.lock().unwrap().is_empty(), "chưa ai duyệt thì chưa gì chạy");

        // Không khai: người chạy thẳng; agent vẫn được chỉ sang REST như cũ.
        for name in ["lever.agent_only", "lever.free"] {
            assert_eq!(call(&app, "ada", name, json!({"distance": 2})).await.unwrap(), 2);
        }
        let refused = call(&app, "agent", "lever.agent_only", json!({"distance": 2})).await;
        assert_eq!(refused.unwrap_err()["code"], "approval_required");
        // Người gọi thẳng REST không chờ.
        let direct = app.post("/api/v1/lever/pull").token("ada").send().await.unwrap();
        assert_eq!(direct.status_code(), StatusCode::OK, "{}", direct.text());

        // Thiếu quyền thì vẫn là "không có tool", không tạo yêu cầu nào.
        let client = app.mcp("stranger").await.unwrap();
        let hidden = client.call_tool(tool("lever.pull", json!({"distance": 1}))).await;
        assert!(hidden.unwrap_err().to_string().contains("Unknown tool"));

        // Đầu vào được miễn chạy ngay, đầu vào khác chờ.
        let free = json!({"distance": 3, "granted": false});
        assert_eq!(call(&app, "ada", "lever.consent", free).await.unwrap(), 3);
        for given in [json!({"distance": 3}), json!({"distance": 3, "granted": true})] {
            asked(&app, "ada", "lever.consent", given).await;
        }

        // `tools/list` nói trước với mô hình.
        let tools = app.mcp("ada").await.unwrap().list_all_tools().await.unwrap();
        let described = |name: &str| {
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            tool.description.clone().unwrap_or_default().contains("waits for a person's approval")
        };
        assert!(described("lever.pull") && !described("lever.agent_only"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn duyet_o_ngoai_mcp_roi_goi_lai_thi_chay_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let input = json!({"distance": 5, "note": "a"});
        let id = asked(&app, "ada", "lever.pull", input.clone()).await;
        // Gọi lại trong lúc chờ, cả khi khoá xếp thứ tự khác: vẫn yêu cầu đó.
        let again: Value = serde_json::from_str(r#"{"note": "a", "distance": 5}"#).unwrap();
        assert_eq!(asked(&app, "ada", "lever.pull", again.clone()).await, id);

        // Người duyệt thấy đủ lệnh.
        let path = format!("/api/v1/kernel/approvals/{id}");
        let seen = app.get(&path).token("boss").send().await.unwrap().json();
        assert_eq!(seen["data"]["summary"], "MCP lever.pull", "{seen}");
        assert_eq!(seen["data"]["permissions"], json!([ACT]));
        let fields = seen["data"]["details"]["fields"].as_array().unwrap();
        let mut shown: Vec<_> = fields.iter().map(|field| &field["name"]).collect();
        shown.sort_by_key(|name| name.to_string());
        assert_eq!(shown, ["distance", "note"]);

        // Không ai duyệt được qua MCP: chính người gọi, người khác, agent.
        for who in ["ada", "boss"] {
            let decision = json!({"id": id, "decision": "approve"});
            let refused = call(&app, who, "kernel.decide_approval", decision).await.unwrap_err();
            assert_eq!(refused["code"], "kernel.approval_outside_mcp", "{refused}");
        }
        assert_eq!(asked(&app, "ada", "lever.pull", input.clone()).await, id, "vẫn còn chờ");
        let machine = approve(&app, "key", &id).await;
        assert_eq!(machine["code"], "kernel.approval_session_required", "{machine}");

        // Chính người đó duyệt ở giao diện ngoài MCP thì được.
        approved(&app, "ada", &id).await;
        // Lệnh khác, credential khác không dùng được lượt này.
        let other = json!({"distance": 6, "note": "a"});
        assert_ne!(asked(&app, "ada", "lever.pull", other).await, id);
        assert_ne!(asked(&app, "key", "lever.pull", input.clone()).await, id);
        assert_ne!(asked(&app, "ada", "lever.consent", input.clone()).await, id);
        assert!(ran.lock().unwrap().is_empty());

        assert_eq!(call(&app, "ada", "lever.pull", again).await.unwrap(), 5);
        {
            let ran = ran.lock().unwrap();
            let [who] = ran.as_slice() else { panic!("{ran:?}") };
            assert!(who.via_mcp() && who.user_id() == Uuid::from_u128(9));
            let approval = who.approval().unwrap();
            assert_eq!(
                (approval.id.to_string(), approval.approved_by),
                (id.clone(), who.user_id())
            );
        }
        // Gọi nữa là xin lượt mới, và nói lệnh trước đã dùng lượt của nó.
        let body = call(&app, "ada", "lever.pull", input.clone()).await.unwrap_err();
        assert_eq!(body["code"], PENDING);
        assert_ne!(body["approval"]["id"], id.as_str());
        assert_eq!(body["approval"]["previous"]["id"], id.as_str(), "{body}");
        assert_eq!(body["approval"]["previous"]["status"], "used");
        assert_eq!(ran.lock().unwrap().len(), 1);

        // Từ chối qua MCP không mở gì nên được; người gọi biết lý do ở lần gọi sau.
        let waiting = body["approval"]["id"].clone();
        let decision = json!({"id": waiting, "decision": "reject", "reason": "Không"});
        let rejected = call(&app, "boss", "kernel.decide_approval", decision).await.unwrap();
        assert_eq!(rejected["status"], "rejected");
        let body = call(&app, "ada", "lever.pull", input).await.unwrap_err();
        assert_eq!(body["approval"]["previous"]["status"], "rejected", "{body}");
        assert_eq!(body["approval"]["previous"]["reason"], "Không");
    })
    .await
    .unwrap();
}

// Lệnh không đòi permission: chỉ chính chủ duyệt, và chỉ ngoài MCP.
#[tokio::test]
async fn lenh_cua_chinh_minh_do_chinh_minh_duyet() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let id = asked(&app, "ada", "lever.own", json!({})).await;
        assert_eq!(approve(&app, "boss", &id).await["code"], "kernel.approval_not_found");
        approved(&app, "ada", &id).await;
        assert_eq!(call(&app, "ada", "lever.own", Value::Null).await.unwrap(), true);
        assert_eq!(ran.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_xet_lai_luc_chay() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        // Người duyệt mất quyền sau lúc duyệt: không chạy, lượt đó chết hẳn.
        let input = json!({"distance": 1});
        let id = asked(&app, "ada", "lever.pull", input.clone()).await;
        approved(&app, "boss", &id).await;
        app.users().set("boss", person(1, &["lever.extra"]));
        let refused = call(&app, "ada", "lever.pull", input.clone()).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_approver_revoked", "{refused}");
        app.users().set("boss", person(1, &[ACT, "lever.extra"]));
        assert_ne!(asked(&app, "ada", "lever.pull", input).await, id);

        // Người gọi có thêm quyền sau lúc xin: lệnh vẫn chỉ chạy với quyền lúc xin.
        let wide = json!({"distance": 99});
        let id = asked(&app, "ada", "lever.pull", wide.clone()).await;
        approved(&app, "boss", &id).await;
        app.users().set("ada", person(9, &[ACT, "lever.extra"]));
        let refused = call(&app, "ada", "lever.pull", wide.clone()).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_too_narrow", "{refused}");
        // Xin lại với quyền mới: người duyệt có đủ thì chạy.
        let id = asked(&app, "ada", "lever.pull", wide.clone()).await;
        approved(&app, "boss", &id).await;
        assert_eq!(call(&app, "ada", "lever.pull", wide.clone()).await.unwrap(), 99);
        // Người duyệt không có thứ handler đòi thêm: không duyệt hộ được.
        app.users().set("boss", person(1, &[ACT]));
        let id = asked(&app, "ada", "lever.pull", wide.clone()).await;
        approved(&app, "boss", &id).await;
        let refused = call(&app, "ada", "lever.pull", wide).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_too_narrow", "{refused}");

        // Người gọi mất quyền trong lúc chờ: lượt duyệt không cứu.
        let last = json!({"distance": 3});
        let id = asked(&app, "ada", "lever.pull", last.clone()).await;
        approved(&app, "boss", &id).await;
        app.users().set("ada", person(9, &[]));
        let client = app.mcp("ada").await.unwrap();
        assert!(client.call_tool(tool("lever.pull", last)).await.is_err());
        assert_eq!(ran.lock().unwrap().len(), 1);

        // Người duyệt hẹp hơn người gọi (chỉ một đơn vị): không duyệt được.
        let unit = OrgId::from_uuid(Uuid::from_u128(77));
        let grant = [(ACT.to_owned(), Grant::new(unit, Scope::Unit))];
        app.users().set("boss", Principal::with_grants(Uuid::from_u128(1), grant));
        let id = asked(&app, "service", "lever.pull", json!({"distance": 4})).await;
        let refused = approve(&app, "boss", &id).await;
        assert_eq!(refused["code"], "kernel.approval_out_of_scope", "{refused}");
    })
    .await
    .unwrap();
}

// Lệnh gắn với phiên bản bản ghi: thiếu `version` thì không hỏi ai; bản ghi đổi sau lúc xin thì không làm gì, phải xin lại.
#[tokio::test]
async fn lenh_sua_ban_ghi_gan_voi_phien_ban_da_doc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        for missing in [json!({}), json!({"version": null}), json!({"version": "*"})] {
            let refused = call(&app, "ada", "lever.edit", missing).await.unwrap_err();
            assert_eq!(refused["code"], "kernel.approval_version_required", "{refused}");
        }
        for (version, outcome) in [("17", None), ("16", Some("kernel.approval_outdated"))] {
            let input = json!({"version": version});
            let id = asked(&app, "ada", "lever.edit", input.clone()).await;
            approved(&app, "boss", &id).await;
            let answer = call(&app, "ada", "lever.edit", input).await;
            assert_eq!(
                answer.err().map(|body| body["code"].as_str().unwrap().to_owned()).as_deref(),
                outcome
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_song_song_mot_yeu_cau_va_mot_lan_chay() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let input = || json!({"distance": 8});
        let ids = futures_util::future::join_all(
            (0..8).map(|_| asked(&app, "ada", "lever.pull", input())),
        )
        .await;
        assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
        approved(&app, "boss", &ids[0]).await;
        let answers = futures_util::future::join_all(
            (0..8).map(|_| call(&app, "ada", "lever.pull", input())),
        )
        .await;
        assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 1, "{answers:?}");
        for refused in answers.iter().filter_map(|answer| answer.as_ref().err()) {
            // Thua lúc dùng lượt duyệt, hay tới sau khi đã dùng xong: không lời nào chạy thêm lần nữa.
            let code = refused["code"].as_str().unwrap();
            assert!(["kernel.approval_just_used", PENDING].contains(&code), "{refused}");
        }
        assert_eq!(ran.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

// Hai đường không dùng chéo lượt duyệt: lượt của lệnh MCP không mở lệnh REST, và ngược lại.
#[tokio::test]
async fn luot_duyet_cua_mcp_va_rest_khong_dung_cheo() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let id = asked(&app, "agent", "lever.pull", json!({"distance": 1})).await;
        approved(&app, "boss", &id).await;
        let rest = |id: String| {
            let request = app.post("/api/v1/lever/pull").token("agent");
            async move { request.header("Autoxide-Approval", &id).send().await.unwrap() }
        };
        assert_eq!(rest(id).await.json()["code"], "kernel.approval_invalid");

        let over_rest = app.post("/api/v1/lever/pull").token("agent").send().await.unwrap();
        let over_rest = over_rest.json()["data"]["id"].as_str().unwrap().to_owned();
        // Duyệt qua MCP bị từ chối cả với lệnh xin qua REST.
        let decision = json!({"id": over_rest, "decision": "approve"});
        let refused = call(&app, "boss", "kernel.decide_approval", decision).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_outside_mcp");
        approved(&app, "boss", &over_rest).await;
        asked(&app, "agent", "lever.pull", json!({"distance": 2})).await;
        assert!(ran.lock().unwrap().is_empty());
        assert_eq!(rest(over_rest).await.status_code(), StatusCode::OK);
        assert_eq!(call(&app, "agent", "lever.pull", json!({"distance": 1})).await.unwrap(), 1);
    })
    .await
    .unwrap();
}

// Người duyệt vừa xác nhận lại (step-up): lệnh đòi xác nhận riêng chạy được với key không bao giờ xác nhận được.
#[tokio::test]
async fn nguoi_duyet_xac_nhan_thay_cho_key() {
    use autoxide_kernel::unstable::access::StepUp;
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let window = autoxide_kernel::time::Duration::from_mins(10);
        let stale = StepUp::new(
            Some(Timestamp::now() - autoxide_kernel::time::Duration::from_mins(20)),
            window,
        );
        let fresh = StepUp::new(Some(Timestamp::now()), window);
        let full = [ACT, "lever.drop"];
        app.users().set("key", person(9, &full).via_api_key(Uuid::from_u128(20)));
        app.users().set("boss", person(1, &full).with_step_up(stale));
        let id = asked(&app, "key", "lever.pull", json!({"distance": 77})).await;
        assert_eq!(approve(&app, "boss", &id).await["code"], "step_up_required");
        app.users().set("boss", person(1, &full).with_step_up(fresh));
        approved(&app, "boss", &id).await;
        assert_eq!(call(&app, "key", "lever.pull", json!({"distance": 77})).await.unwrap(), 77);
    })
    .await
    .unwrap();
}

// Cùng một `Idempotency-Key` cho mọi lần gửi của một ý định: câu "đang chờ" không bị giữ làm kết quả, lần chạy thật thì có.
#[tokio::test]
async fn cau_cho_duyet_khong_bi_giu_theo_idempotency_key() {
    use autoxide_kernel::unstable::idempotency::IdempotencyStore;
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = TestApp::builder(test)
            .principal("ada", person(9, &[ACT]))
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Lever(ran.clone()))
            .build()
            .await
            .unwrap();
        let key = Uuid::now_v7().to_string();
        // `request` gửi đúng một request (`call_tool` còn đọc `tools/list` trước, cùng key).
        let client = app.mcp("ada").await.unwrap().with_header("Idempotency-Key", &key);
        let call = json!({"name": "lever.pull", "arguments": {"distance": 4}});
        let waiting = client.request("tools/call", call.clone()).await.unwrap();
        let body: Value =
            serde_json::from_str(waiting["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["code"], PENDING, "{body}");
        approved(&app, "ada", body["approval"]["id"].as_str().unwrap()).await;
        for _ in 0..2 {
            let done = client.request("tools/call", call.clone()).await.unwrap();
            assert_eq!(done["structuredContent"], json!({"data": 4}), "{done}");
        }
        assert_eq!(ran.lock().unwrap().len(), 1, "lần gửi lại nhận kết quả đã giữ");
    })
    .await
    .unwrap();
}

// Cùng người ở hai khách: lượt duyệt của khách này không mở lệnh giống hệt ở khách kia.
#[tokio::test]
async fn luot_duyet_khong_qua_khach_khac() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "in-a", 9, &[ACT])
            .user_in("b", "in-b", 9, &[ACT])
            .module(Lever(ran.clone()))
            .build()
            .await
            .unwrap();
        let input = json!({"distance": 4});
        let id = asked(&app, "in-a", "lever.pull", input.clone()).await;
        approved(&app, "in-a", &id).await;
        let other = asked(&app, "in-b", "lever.pull", input.clone()).await;
        assert_ne!(other, id);
        assert_eq!(approve(&app, "in-b", &id).await["code"], "kernel.approval_not_found");
        assert!(ran.lock().unwrap().is_empty());
        assert_eq!(call(&app, "in-a", "lever.pull", input).await.unwrap(), 4);
    })
    .await
    .unwrap();
}
