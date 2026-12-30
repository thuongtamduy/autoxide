//! Các mép của bước chờ duyệt qua MCP (`requires_approval_over_mcp`): xác nhận lại là việc của người duyệt, quyền đổi giữa
//! lúc xin và lúc chạy, bấm duyệt đúng lúc gọi, huỷ việc nền, lệnh không ai duyệt được. Chạy trên cả SQLite và Postgres.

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
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::{OAuthAccess, StepUp};
use autoxide_kernel::unstable::mcp::Background;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const ACT: &str = "probe.act";
const PROBE_ACT: Permission = ScopedPermission::new(ACT, "Act.").permission();
const PROBE_A: Permission = Permission::new("probe.a", "A.");
const PROBE_B: Permission = Permission::new("probe.b", "B.");
const PROBE_DROP: Permission = Permission::new("probe.drop", "Drop.").with_risk(Risk::Destructive);
const PENDING: &str = "kernel.approval_pending";
const PUBLIC: &str = "http://localhost:8080";

/// Người gọi mà thân tool thấy ở từng lần chạy thật.
type Ran = Arc<Mutex<Vec<Principal>>>;

#[derive(
    Debug, serde::Deserialize, autoxide_kernel::http::Validate, autoxide_kernel::http::Schema,
)]
#[serde(deny_unknown_fields)]
struct Amount {
    /// Any number from 0.
    #[validate(range(min = 0))]
    amount: i64,
}

/// State of a work.
#[derive(Debug, serde::Serialize, autoxide_kernel::http::Schema)]
struct Work {
    /// `running`, `done` or `cancelled`.
    status: String,
}

/// Either; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/either",
    permission = ["probe.a", "probe.b"],
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn either() -> String {
    "done".to_owned()
}

/// `status_waits`: khai sai, tool trạng thái của việc nền cũng chờ duyệt.
struct Probe {
    ran: Ran,
    status_waits: bool,
}

impl Probe {
    // Thân tool không hỏi lại quyền: quyền đã khai ở `requires`.
    fn records(&self, name: &'static str) -> Tool {
        let ran = self.ran.clone();
        Tool::new(name, "Do it.", move |_: TenantContext, who: Principal, _: NoInput| {
            let ran = ran.clone();
            async move {
                ran.lock().unwrap().push(who);
                Ok::<_, Error>(true)
            }
        })
        .requires_approval_over_mcp()
    }
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_ACT, PROBE_A, PROBE_B, PROBE_DROP])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![either])?;
        let ran = self.ran.clone();
        let state = |name| {
            Tool::new(name, "State.", |_: TenantContext, _: Principal, _: NoInput| async {
                Ok::<_, Error>(Work { status: "running".to_owned() })
            })
            .requires(PROBE_A)
        };
        let status = match self.status_waits {
            true => state("state").requires_approval_over_mcp(),
            false => state("state").read_only(),
        };
        context.tools(vec![
            state("start").runs_in_background(
                Background::new("state", "status", |_| Some(json!({})))
                    .working(&["running"])
                    .completed(&["done"])
                    .cancelled(&["cancelled"])
                    .cancel_with("stop"),
            ),
            status,
            self.records("stop").requires(PROBE_A),
            self.records("mine").for_any_signed_in(),
            self.records("either").requires(PROBE_A).or_requires(PROBE_B),
            self.records("scoped").requires(PROBE_ACT),
            self.records("drop").requires(PROBE_DROP).destructive(),
            // Khai quyền thường, thân tool mới đòi việc nhạy cảm.
            Tool::new(
                "inside",
                "Inside.",
                |_: TenantContext, who: Principal, _: NoInput| async move {
                    who.require(&PROBE_DROP)?;
                    who.require_fresh(&PROBE_A)?;
                    Ok::<_, Error>(true)
                },
            )
            .requires(PROBE_A)
            .requires_approval_over_mcp(),
            Tool::new("count", "Count.", move |_: TenantContext, who: Principal, input: Amount| {
                let ran = ran.clone();
                async move {
                    ran.lock().unwrap().push(who);
                    Ok::<_, Error>(input.amount)
                }
            })
            .requires(PROBE_A)
            .requires_approval_over_mcp(),
            Tool::new(
                "free",
                "Free.",
                |_: TenantContext, _: Principal, input: Amount| async move {
                    Ok::<_, Error>(input.amount)
                },
            )
            .requires(PROBE_A),
        ])
    }
}

/// Máy chủ uỷ quyền giả: chỉ để token OAuth được nhận đúng `resource`.
struct FakeServer;

impl autoxide_kernel::unstable::access::AuthorizationServer for FakeServer {
    fn metadata(&self, _: &str) -> serde_json::Map<String, Value> {
        serde_json::Map::new()
    }
}

fn person(id: u128, names: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(id), names.iter().map(|name| (*name).to_owned()))
}

async fn app(test: &TestDatabase) -> (TestApp, Ran) {
    let ran = Ran::default();
    let agent =
        |names| person(7, names).via_api_key(Uuid::from_u128(22)).with_actor_kind(ActorKind::Agent);
    let service = person(8, &["probe.a"]).via_api_key(Uuid::from_u128(21));
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", PUBLIC)
        .provide::<dyn autoxide_kernel::unstable::access::AuthorizationServer>(Arc::new(FakeServer))
        .principal("agent", agent(&["probe.a"]))
        .principal("service", service.with_actor_kind(ActorKind::Service))
        .principal("ada", person(9, &["probe.a"]))
        .principal("boss", person(1, &[ACT, "probe.a", "probe.b", "probe.drop"]))
        .principal("small", person(2, &["probe.a"]))
        .module(Probe { ran: ran.clone(), status_waits: false })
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

async fn asked(app: &TestApp, who: &str, name: &str, input: Value) -> String {
    let body = call(app, who, name, input).await.unwrap_err();
    assert_eq!(body["code"], PENDING, "{who} {name}: {body}");
    body["approval"]["id"].as_str().unwrap().to_owned()
}

async fn approved(app: &TestApp, who: &str, id: &str) {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    let answer = app.post(&path).token(who).send().await.unwrap().json();
    assert_eq!(answer["data"]["status"], "approved", "{answer}");
}

/// Đăng nhập (hay xác nhận lại) cách đây `minutes` phút; `None`: credential không bao giờ xác nhận được.
fn confirmed(minutes: Option<i64>) -> StepUp {
    let at = minutes.map(|minutes| Timestamp::now() - Duration::from_mins(minutes));
    StepUp::new(at, Duration::from_mins(10))
}

// Quyền rủi ro cao: client OAuth không bao giờ xác nhận lại được, nên người duyệt xác nhận thay; phiên của người thì vẫn phải
// tự xác nhận, cả lúc xin lẫn lúc dùng lượt đã duyệt (chính sách của họ có thể chặt hơn của người duyệt).
#[tokio::test]
async fn quyen_nhay_cam_do_nguoi_duyet_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let client =
            OAuthAccess::new(Uuid::from_u128(40), "client".to_owned(), format!("{PUBLIC}/mcp"));
        let oauth = person(5, &["probe.drop"])
            .with_oauth(client)
            .with_actor_kind(ActorKind::Agent)
            .with_step_up(confirmed(None));
        app.users().set("ada", oauth);
        let id = asked(&app, "ada", "probe.drop", json!({})).await;
        let boss = person(1, &["probe.drop"]);
        app.users().set("boss", boss.clone().with_step_up(confirmed(Some(60))));
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let stale = app.post(&path).token("boss").send().await.unwrap().json();
        assert_eq!(stale["code"], "step_up_required", "{stale}");
        assert_eq!(asked(&app, "ada", "probe.drop", json!({})).await, id);
        assert!(ran.lock().unwrap().is_empty());
        app.users().set("boss", boss.with_step_up(confirmed(Some(0))));
        approved(&app, "boss", &id).await;
        assert_eq!(call(&app, "ada", "probe.drop", json!({})).await.unwrap(), true);
        assert_eq!(ran.lock().unwrap().len(), 1);

        let session = |minutes| {
            let who = person(9, &["probe.drop"]).with_step_up(confirmed(Some(minutes)));
            app.users().set("ada", who);
        };
        let refused = async || {
            let body = call(&app, "ada", "probe.drop", json!({})).await.unwrap_err();
            assert_eq!(body["code"], "step_up_required", "{body}");
        };
        session(60);
        refused().await;
        session(0);
        let id = asked(&app, "ada", "probe.drop", json!({})).await;
        approved(&app, "boss", &id).await;
        // Phiên cũ đi trong lúc chờ: xác nhận lại rồi dùng được đúng lượt đó.
        session(60);
        refused().await;
        assert_eq!(ran.lock().unwrap().len(), 1);
        session(0);
        assert_eq!(call(&app, "ada", "probe.drop", json!({})).await.unwrap(), true);
        assert_eq!(ran.lock().unwrap().len(), 2);
        // Việc nhạy cảm mà chỉ thân tool đòi: phiên cũ cũng bị đòi ở đó, dù người duyệt không bị khách của họ đòi gì.
        let both = &["probe.a", "probe.drop"];
        app.users().set("boss", person(1, both));
        for (minutes, runs) in [(60, false), (0, true)] {
            app.users().set("ada", person(9, both).with_step_up(confirmed(Some(minutes))));
            let id = asked(&app, "ada", "probe.inside", json!({})).await;
            approved(&app, "boss", &id).await;
            let answer = call(&app, "ada", "probe.inside", json!({})).await;
            let code = answer.as_ref().err().map(|body| body["code"].clone());
            assert_eq!(code, (!runs).then(|| json!("step_up_required")), "{answer:?}");
        }
        // Thiếu hẳn quyền thì vẫn như không có tool.
        app.users().set("ada", person(9, &["probe.a"]).with_step_up(confirmed(Some(60))));
        let client = app.mcp("ada").await.unwrap();
        let hidden = client.call_tool(tool("probe.drop", json!({}))).await;
        assert!(hidden.unwrap_err().to_string().contains("Unknown tool"));
    })
    .await
    .unwrap();
}

// Mở được tool lúc xin bằng quyền này, lúc chạy bằng quyền kia: phần chung không mở được tool thì tool không chạy, dù thân tool
// không tự hỏi. REST cũng vậy.
#[tokio::test]
async fn phan_quyen_chung_van_phai_mo_duoc_lenh() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let id = asked(&app, "ada", "probe.either", json!({})).await;
        approved(&app, "small", &id).await;
        app.users().set("ada", person(9, &["probe.b"]));
        let refused = call(&app, "ada", "probe.either", json!({})).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_too_narrow", "{refused}");

        // Quyền theo đơn vị: xin ở đơn vị 77, lúc chạy chỉ còn ở đơn vị 78.
        let at = |unit: u128| {
            let grant = Grant::new(OrgId::from_uuid(Uuid::from_u128(unit)), Scope::Unit);
            Principal::with_grants(Uuid::from_u128(9), [(ACT.to_owned(), grant)])
        };
        app.users().set("ada", at(77));
        let id = asked(&app, "ada", "probe.scoped", json!({})).await;
        approved(&app, "boss", &id).await;
        app.users().set("ada", at(78));
        let refused = call(&app, "ada", "probe.scoped", json!({})).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_too_narrow", "{refused}");
        assert!(ran.lock().unwrap().is_empty());

        let send = async |id: Option<&str>| {
            let mut request = app.post("/api/v1/probe/either").token("agent");
            if let Some(id) = id {
                request = request.header("Autoxide-Approval", id);
            }
            request.send().await.unwrap().json()
        };
        let id = send(None).await["data"]["id"].as_str().unwrap().to_owned();
        approved(&app, "small", &id).await;
        let key = person(7, &["probe.b"]).via_api_key(Uuid::from_u128(22));
        app.users().set("agent", key.with_actor_kind(ActorKind::Agent));
        let refused = send(Some(&id)).await;
        assert_eq!(refused["code"], "kernel.approval_too_narrow", "{refused}");
    })
    .await
    .unwrap();
}

// Gọi lại đúng lúc người duyệt bấm: dùng lượt vừa duyệt, không bày ra yêu cầu thứ hai cho cùng một ý định.
#[tokio::test]
async fn goi_dung_luc_duyet_khong_sinh_yeu_cau_thu_hai() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        for round in 0..40_u64 {
            let input = json!({"amount": round});
            let id = asked(&app, "ada", "probe.count", input.clone()).await;
            let ((), answer) = tokio::join!(
                async {
                    // Dịch dần thời điểm duyệt để rơi vào mọi chỗ của lời gọi; đúng sai không phụ thuộc nó.
                    let shift = std::time::Duration::from_micros(round % 10 * 300);
                    tokio::time::sleep(shift).await;
                    // Câu trả lời đọc lại dòng: lệnh có thể đã kịp dùng lượt (`used`), nên chỉ xét là duyệt được.
                    let path = format!("/api/v1/kernel/approvals/{id}/approve");
                    let answer = app.post(&path).token("boss").send().await.unwrap();
                    assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
                },
                call(&app, "ada", "probe.count", input.clone()),
            );
            match answer {
                Ok(_) => {}
                Err(body) => {
                    assert_eq!(body["approval"]["id"], id.as_str(), "vòng {round}: {body}");
                    call(&app, "ada", "probe.count", input).await.unwrap();
                }
            }
            assert_eq!(ran.lock().unwrap().len(), usize::try_from(round).unwrap() + 1);
        }
        let waiting = app.get("/api/v1/kernel/approvals?status=pending").token("boss");
        assert_eq!(waiting.send().await.unwrap().json()["data"], json!([]));
    })
    .await
    .unwrap();
}

// Đối số tool không đọc được: đúng lỗi của tool không phải chờ (cùng một đường đọc), không chép giá trị đã gửi, và không có yêu
// cầu nào để ai phải duyệt.
#[tokio::test]
async fn doi_so_sai_bi_tu_choi_truoc_khi_xin_duyet() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let many: Vec<u32> = (0..20_000).collect();
        for wrong in [
            json!({"amount": "hunter2"}),
            json!({"amount": 1.5}),
            json!({}),
            Value::Null,
            json!({"amount": 1, "extra": "hunter2"}),
            json!({"amount": -1}),
            json!({"amount": 1, "note": "a\u{0}b"}),
            json!({"amount": many}),
        ] {
            let refused = call(&app, "ada", "probe.count", wrong.clone()).await.unwrap_err();
            let direct = call(&app, "ada", "probe.free", wrong).await.unwrap_err();
            assert_eq!(refused, direct);
            assert_ne!(refused["code"], PENDING);
            assert!(!refused.to_string().contains("hunter2"), "{refused}");
        }
        let asked_for = app.get("/api/v1/kernel/approvals").token("ada").send().await.unwrap();
        assert_eq!(asked_for.json()["data"], json!([]));
        assert!(ran.lock().unwrap().is_empty());
        asked(&app, "ada", "probe.count", json!({"amount": 1})).await;
    })
    .await
    .unwrap();
}

// Ai chạy được thì gọi tiếp ngay (muốn chạy lần hai) trong lúc các lời gọi giống hệt cũ chưa xong: yêu cầu lần hai còn nguyên,
// và số lần chạy đúng bằng số lần duyệt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lan_chay_thu_hai_khong_mat_yeu_cau() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let approve = async |id: &str| {
            let path = format!("/api/v1/kernel/approvals/{id}/approve");
            let answer = app.post(&path).token("boss").send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        };
        for round in 0..25_usize {
            let input = json!({"amount": round});
            let id = asked(&app, "ada", "probe.count", input.clone()).await;
            let calls = (0..6).map(async |_| {
                // Gọi tới khi lượt được duyệt đã được dùng; ai dùng nó thì gọi thêm lần nữa.
                loop {
                    match call(&app, "ada", "probe.count", input.clone()).await {
                        Ok(_) => {
                            let again = call(&app, "ada", "probe.count", input.clone()).await;
                            return Some(again.unwrap_err());
                        }
                        Err(body) if body["approval"]["id"] == id.as_str() => {}
                        Err(_) => return None,
                    }
                }
            });
            let ((), answers) = tokio::join!(approve(&id), futures_util::future::join_all(calls));
            let second: Vec<_> = answers.into_iter().flatten().collect();
            let [second] = second.as_slice() else { panic!("vòng {round}: {second:?}") };
            assert_eq!(second["code"], PENDING, "vòng {round}: {second}");
            assert_eq!(ran.lock().unwrap().len(), round * 2 + 1);

            let second = second["approval"]["id"].as_str().unwrap();
            let waiting = app.get("/api/v1/kernel/approvals?status=pending").token("boss");
            let waiting = waiting.send().await.unwrap().json();
            assert_eq!(waiting["data"].as_array().unwrap().len(), 1, "vòng {round}: {waiting}");
            assert_eq!(waiting["data"][0]["id"], second, "vòng {round}");
            approve(second).await;
            call(&app, "ada", "probe.count", input).await.unwrap();
            assert_eq!(ran.lock().unwrap().len(), round * 2 + 2);
        }
    })
    .await
    .unwrap();
}

// Nhiều lời gọi giống hệt đúng lúc duyệt: chạy một lần; không ai được trả về một yêu cầu đã chết, và ai được trả về yêu cầu
// mới thì được báo lệnh trước đã dùng lượt của nó.
#[tokio::test]
async fn nhieu_loi_goi_dung_luc_duyet_chi_chay_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        for round in 0..15_u64 {
            let input = json!({"amount": round});
            let id = asked(&app, "ada", "probe.count", input.clone()).await;
            let calls = (0..5).map(|_| call(&app, "ada", "probe.count", input.clone()));
            let (answer, answers) = tokio::join!(
                async {
                    let shift = std::time::Duration::from_micros(round % 5 * 700);
                    tokio::time::sleep(shift).await;
                    let path = format!("/api/v1/kernel/approvals/{id}/approve");
                    app.post(&path).token("boss").send().await.unwrap()
                },
                futures_util::future::join_all(calls),
            );
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
            let ran_now = answers.iter().filter(|answer| answer.is_ok()).count();
            assert!(ran_now <= 1, "vòng {round}: {answers:?}");
            for body in answers.iter().filter_map(|answer| answer.as_ref().err()) {
                if body["code"] == "kernel.approval_just_used" {
                    continue;
                }
                assert_eq!(body["code"], PENDING, "{body}");
                let told = &body["approval"];
                assert!(
                    told["id"] == id.as_str()
                        || (told["previous"]["id"] == id.as_str()
                            && told["previous"]["status"] == "used"),
                    "vòng {round}: {body}"
                );
            }
            if ran_now == 0 {
                call(&app, "ada", "probe.count", input).await.unwrap();
            }
            assert_eq!(ran.lock().unwrap().len(), usize::try_from(round).unwrap() + 1);
        }
    })
    .await
    .unwrap();
}

// `tasks/cancel` mà lệnh huỷ phải chờ duyệt: client biết là chưa huỷ và yêu cầu nào đang chờ.
#[tokio::test]
async fn huy_viec_nen_con_cho_duyet_thi_client_biet() {
    TestDatabase::run(async |test| {
        let (app, ran) = app(test).await;
        let tasks = json!({"extensions": {"io.modelcontextprotocol/tasks": {}}});
        let client = app.mcp("ada").await.unwrap().with_client_capabilities(tasks);
        let start = json!({"name": "probe.start", "arguments": {}});
        let started = client.request("tools/call", start).await.unwrap();
        let cancel = json!({"taskId": started["taskId"]});
        let refused = client.request("tasks/cancel", cancel.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("Nothing was done yet"), "{refused}");
        assert!(ran.lock().unwrap().is_empty());
        let waiting = app.get("/api/v1/kernel/approvals").token("ada").send().await.unwrap().json();
        approved(&app, "boss", waiting["data"][0]["id"].as_str().unwrap()).await;
        // Mọi lời từ chối của bước duyệt đều tới client, không chỉ câu "còn chờ".
        app.users().set("boss", person(1, &[]));
        let refused = client.request("tasks/cancel", cancel.clone()).await.unwrap_err();
        assert!(refused.to_string().contains("can no longer approve"), "{refused}");
        client.request("tasks/cancel", cancel.clone()).await.unwrap_err();
        let waiting = app.get("/api/v1/kernel/approvals?status=pending").token("ada");
        let waiting = waiting.send().await.unwrap().json();
        approved(&app, "ada", waiting["data"][0]["id"].as_str().unwrap()).await;
        client.request("tasks/cancel", cancel).await.unwrap();
        assert_eq!(ran.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

// Lệnh không đòi permission do tài khoản dịch vụ gọi: không ai duyệt được, nên nói ngay thay vì để một yêu cầu treo.
#[tokio::test]
async fn lenh_khong_ai_duyet_duoc_thi_bao_ngay() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let refused = call(&app, "service", "probe.mine", json!({})).await.unwrap_err();
        assert_eq!(refused["code"], "kernel.approval_no_decider", "{refused}");
        asked(&app, "agent", "probe.mine", json!({})).await;
        asked(&app, "service", "probe.either", json!({})).await;
    })
    .await
    .unwrap();
}

// Tool trạng thái của việc nền mà cũng chờ duyệt: lỗi khai báo, không phải lỗi lúc chạy.
#[tokio::test]
async fn tool_trang_thai_khong_duoc_cho_duyet() {
    TestDatabase::run(async |test| {
        let module = Probe { ran: Ran::default(), status_waits: true };
        let failed = TestApp::builder(test).module(module).build().await.map(drop).unwrap_err();
        assert!(failed.to_string().contains("whose every MCP call waits"), "{failed}");
    })
    .await
    .unwrap();
}
