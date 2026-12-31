//! Duyệt lệnh khi khách chỉ đọc: chỉ lệnh mang dấu `allowed_while_read_only` duyệt được và chạy được; yêu cầu khác bị từ chối
//! `tenant_read_only` mà vẫn nguyên, khách ghi lại được thì duyệt tiếp. Từ chối (reject) thì luôn được. REST và MCP cùng luật;
//! khách tạm khoá vẫn chặn hết. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Permission, Principal, Risk};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::approvals::{NewApproval, raise};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, signed_in_long_ago, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const REMOVE: &str = "comments.remove";
const COMMENTS_REMOVE: Permission =
    Permission::new(REMOVE, "Remove comments.").with_risk(Risk::Destructive);
const BOSS: u128 = 1;
const AGENT: u128 = 7;

/// Tên các lệnh đã thật sự chạy.
type Ran = Arc<Mutex<Vec<&'static str>>>;

/// Take a comment down on request.
#[endpoint(delete, path = "/taken-down", permission = "comments.remove", approval = "agent",
    responses((status = 204, description = "Taken down.")))]
async fn take_down(State(ran): State<Ran>, _: TenantContext, _: Principal) -> NoContent {
    ran.lock().unwrap().push("take_down");
    NoContent
}

/// Tidy the comments up.
#[endpoint(delete, path = "/tidied", permission = "comments.remove", approval = "agent",
    responses((status = 204, description = "Tidied up.")))]
async fn tidy(State(ran): State<Ran>, _: TenantContext, _: Principal) -> NoContent {
    ran.lock().unwrap().push("tidy");
    NoContent
}

struct Comments(Ran);

impl Module for Comments {
    fn manifest(&self) -> Manifest {
        Manifest::new("comments", "").permissions([COMMENTS_REMOVE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let marked = routes![take_down].allowed_while_read_only();
        context.routes(marked.merge(routes![tidy]).with_state(self.0.clone()))?;
        let tool = |name: &'static str| {
            let ran = self.0.clone();
            Tool::new(name, "Remove.", move |_: TenantContext, _: Principal, _: NoInput| {
                let ran = ran.clone();
                async move {
                    ran.lock().unwrap().push(name);
                    Ok::<_, Error>(true)
                }
            })
            .requires(COMMENTS_REMOVE)
        };
        context.tools(vec![
            // Hai dấu trên một tool, theo cả hai thứ tự.
            tool("take_down").allowed_while_read_only().requires_approval_over_mcp(),
            tool("take_down_too").requires_approval_over_mcp().allowed_while_read_only(),
            tool("tidy").requires_approval_over_mcp(),
        ])
    }
}

struct Office {
    app: TestApp,
    ran: Ran,
    /// Đổi thì lệnh của agent mang `Idempotency-Key` khác: một ý định mới, không phải lần gửi lại.
    intent: AtomicU32,
}

impl Office {
    async fn open(test: &TestDatabase) -> Office {
        let ran = Ran::default();
        let person = |id| Principal::new(Uuid::from_u128(id), [REMOVE.to_owned()]);
        let app = TestApp::builder(test)
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
            .user("platform", 99, &["kernel.tenants.manage", "kernel.tenants.read"])
            .tenant("acme")
            .principal_in("acme", "boss", person(BOSS))
            .principal_in("acme", "tired", signed_in_long_ago(person(2), &[]))
            .principal_in("acme", "boss_key", person(BOSS).via_api_key(Uuid::from_u128(30)))
            .user_in("acme", "stranger", 3, &[])
            .principal_in(
                "acme",
                "agent",
                person(AGENT).via_api_key(Uuid::from_u128(22)).with_actor_kind(ActorKind::Agent),
            )
            .publish_users()
            .module(Comments(ran.clone()))
            .build()
            .await
            .unwrap();
        Office { app, ran, intent: AtomicU32::new(0) }
    }

    async fn read_only(&self, on: bool) {
        self.app.set_read_only("acme", on).await.unwrap();
    }

    async fn status(&self, status: &str) {
        let id = self.app.tenant("acme").await.unwrap().id();
        let path = format!("/api/v1/kernel/tenants/{id}");
        let change = self.app.patch(&path).token("platform").json(json!({"status": status}));
        let answer = change.send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    }

    fn took(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.ran.lock().unwrap())
    }

    /// `DELETE` của agent, với `Idempotency-Key` cố định theo lệnh và ý định; `approval`: lượt đã duyệt.
    async fn send(&self, path: &str, approval: Option<&str>) -> (StatusCode, Value) {
        let request = self.app.delete(&format!("/api/v1/comments/{path}")).token("agent");
        let mut request = request
            .header("Idempotency-Key", &format!("{path}-{}", self.intent.load(Ordering::SeqCst)));
        if let Some(id) = approval {
            request = request.header("Autoxide-Approval", id);
        }
        answered(request.send().await.unwrap())
    }

    async fn asked(&self, path: &str) -> String {
        let (status, body) = self.send(path, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        body["data"]["id"].as_str().unwrap().to_owned()
    }

    /// Gọi tool của module bằng key của agent: `Ok(())` là đã chạy, `Err` là thân lỗi.
    async fn call(&self, who: &str, name: &str, input: Value) -> Result<Value, Value> {
        let client = self.app.mcp(who).await.unwrap();
        let answer = client.call_tool(tool(name, input)).await.unwrap();
        client.cancel().await.unwrap();
        let body = answer.structured_content.unwrap();
        if answer.is_error == Some(true) { Err(body) } else { Ok(body["data"].clone()) }
    }

    async fn asked_over_mcp(&self, name: &str) -> String {
        let body = self.call("agent", name, json!({})).await.unwrap_err();
        assert_eq!(body["code"], "kernel.approval_pending", "{body}");
        body["approval"]["id"].as_str().unwrap().to_owned()
    }

    /// Yêu cầu do một module tạo, không phải lệnh của agent.
    async fn raised(&self) -> String {
        let tenant = self.app.tenant("acme").await.unwrap();
        let who = Uuid::from_u128(AGENT);
        let permissions = vec![REMOVE.to_owned()];
        let approval = NewApproval::new("comments.purge", "purge-1", "Purge", who, permissions);
        let write = tenant.db().begin_write().await.unwrap();
        let id = raise(&write, &tenant, approval).await.unwrap();
        write.commit().await.unwrap();
        id.to_string()
    }

    /// `POST …/approve`, với một `Idempotency-Key` cố định theo người và yêu cầu.
    async fn approve(&self, who: &str, id: &str) -> (StatusCode, Value) {
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let key = format!("approve-{id}");
        answered(
            self.app.post(&path).token(who).header("Idempotency-Key", &key).send().await.unwrap(),
        )
    }

    async fn reject(&self, who: &str, id: &str) -> (StatusCode, Value) {
        let path = format!("/api/v1/kernel/approvals/{id}/reject");
        answered(
            self.app.post(&path).token(who).json(json!({"reason": "No"})).send().await.unwrap(),
        )
    }

    /// (trạng thái, người quyết) của yêu cầu, như người duyệt thấy.
    async fn state(&self, id: &str) -> (String, Value) {
        let path = format!("/api/v1/kernel/approvals/{id}");
        let body = self.app.get(&path).token("boss").send().await.unwrap().json();
        let data = &body["data"];
        (data["status"].as_str().unwrap_or_default().to_owned(), data["decided_by"].clone())
    }
}

fn answered(answer: autoxide_testkit::TestResponse) -> (StatusCode, Value) {
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

#[track_caller]
fn refused(answer: &(StatusCode, Value), code: &str) {
    assert_eq!((answer.0, answer.1["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)));
}

#[track_caller]
fn decided(answer: &(StatusCode, Value), status: &str) {
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    assert_eq!(answer.1["data"]["status"], status, "{}", answer.1);
}

#[tokio::test]
async fn lenh_co_dau_xin_duyet_va_chay_khi_khach_chi_doc() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        // Xin lúc khách còn ghi được, hay lúc đã chỉ đọc: như nhau.
        for before in [true, false] {
            office.read_only(!before).await;
            let id = office.asked("taken-down").await;
            office.read_only(true).await;
            // Quyền của người duyệt không nới: không quyền, bằng API key, chưa xác nhận lại, chính agent.
            assert_eq!(office.approve("stranger", &id).await.0, StatusCode::NOT_FOUND);
            for machine in ["boss_key", "agent"] {
                refused(&office.approve(machine, &id).await, "kernel.approval_session_required");
            }
            assert_eq!(office.approve("tired", &id).await.1["code"], "step_up_required");
            assert_eq!(office.state(&id).await, ("pending".to_owned(), Value::Null));

            decided(&office.approve("boss", &id).await, "approved");
            // Gửi lại đúng lần duyệt đó (cùng key): câu trả lời cũ, không phải "đã quyết rồi".
            decided(&office.approve("boss", &id).await, "approved");
            assert!(office.took().is_empty(), "duyệt chưa chạy gì");
            for _ in 0..2 {
                let (status, body) = office.send("taken-down", Some(&id)).await;
                assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            }
            assert_eq!(office.took(), ["take_down"], "một lượt duyệt chạy một lần");
            assert_eq!(office.state(&id).await.0, "used");
            office.intent.fetch_add(1, Ordering::SeqCst);
        }
        for name in ["take_down", "take_down_too"] {
            let full = format!("comments.{name}");
            let id = office.asked_over_mcp(&full).await;
            decided(&office.approve("boss", &id).await, "approved");
            assert_eq!(office.call("agent", &full, json!({})).await.unwrap(), true);
            assert_eq!(office.took(), [name]);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_khac_khong_duyet_duoc_va_con_nguyen() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let ids = [
            office.asked("tidied").await,
            office.asked_over_mcp("comments.tidy").await,
            office.raised().await,
        ];
        office.read_only(true).await;
        for id in &ids {
            assert_eq!(
                office.approve("stranger", id).await.0,
                StatusCode::NOT_FOUND,
                "không lộ gì"
            );
            // Cả người chưa xác nhận lại: không bắt xác nhận cho một việc chưa làm được.
            for who in ["tired", "boss", "boss"] {
                refused(&office.approve(who, id).await, "tenant_read_only");
            }
            assert_eq!(office.state(id).await, ("pending".to_owned(), Value::Null));
        }
        // Agent gửi lại: lệnh bị chặn như gọi thẳng, với hay không với lượt duyệt.
        refused(&office.send("tidied", None).await, "tenant_read_only");
        refused(&office.send("tidied", Some(&ids[0])).await, "tenant_read_only");
        let again = office.call("agent", "comments.tidy", json!({})).await.unwrap_err();
        assert_eq!(again["code"], "tenant_read_only", "{again}");

        // Khách ghi lại được: đúng yêu cầu đó, cùng `Idempotency-Key`, duyệt được.
        office.read_only(false).await;
        for id in &ids {
            decided(&office.approve("boss", id).await, "approved");
        }
        // Đã duyệt rồi khách mới thành chỉ đọc: lệnh không chạy, lượt duyệt không mất.
        office.read_only(true).await;
        refused(&office.send("tidied", Some(&ids[0])).await, "tenant_read_only");
        let again = office.call("agent", "comments.tidy", json!({})).await.unwrap_err();
        assert_eq!(again["code"], "tenant_read_only", "{again}");
        assert!(office.took().is_empty());
        for id in &ids {
            assert_eq!(office.state(id).await.0, "approved");
        }
        // Yêu cầu đã quyết: nói đúng điều đó, không nói "khách chỉ đọc".
        let path = format!("/api/v1/kernel/approvals/{}/approve", ids[0]);
        let late = office.app.post(&path).token("boss").send().await.unwrap();
        assert_eq!(late.status_code(), StatusCode::CONFLICT, "{}", late.text());

        office.read_only(false).await;
        let (status, body) = office.send("tidied", Some(&ids[0])).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(office.call("agent", "comments.tidy", json!({})).await.unwrap(), true);
        assert_eq!(office.took(), ["tidy", "tidy"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_luon_duoc_khi_khach_chi_doc() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let ids =
            [office.asked("tidied").await, office.asked("taken-down").await, office.raised().await];
        let over_mcp = office.asked_over_mcp("comments.tidy").await;
        office.read_only(true).await;
        for id in &ids {
            assert_eq!(office.reject("stranger", id).await.0, StatusCode::NOT_FOUND);
            decided(&office.reject("boss", id).await, "rejected");
        }
        let tools = office.app.mcp("boss").await.unwrap().list_all_tools().await.unwrap();
        assert!(tools.iter().any(|tool| tool.name == "kernel.decide_approval"));
        let approve = json!({"id": over_mcp, "decision": "approve"});
        let error = office.call("boss", "kernel.decide_approval", approve).await.unwrap_err();
        assert_eq!(error["code"], "kernel.approval_outside_mcp", "{error}");
        let reject = json!({"id": over_mcp, "decision": "reject", "reason": "No"});
        let answer = office.call("boss", "kernel.decide_approval", reject).await.unwrap();
        assert_eq!(answer["status"], "rejected", "{answer}");

        // Đã từ chối thì khách ghi lại được cũng không chạy nữa.
        office.read_only(false).await;
        let (status, body) = office.send("tidied", Some(&ids[0])).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("kernel.approval_invalid"))
        );
        assert!(office.took().is_empty());
    })
    .await
    .unwrap();
}

// Nâng cấp khi đang có yêu cầu chờ: dòng cũ coi như không dấu. Vẫn duyệt được lúc khách ghi được, từ chối được để xin lại.
#[tokio::test]
async fn yeu_cau_co_tu_truoc_khi_nang_cap_coi_nhu_khong_dau() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let old = office.asked("taken-down").await;
        let mut steps = 0;
        loop {
            let reverted = office.app.migrate_down("kernel", 1).await.unwrap();
            steps += 1;
            if reverted == ["kernel/m0016_approval_while_read_only"] {
                break;
            }
        }
        let applied = office.app.migrate_up_steps("kernel", steps).await.unwrap();
        assert_eq!(applied.len(), usize::try_from(steps).unwrap());

        office.read_only(true).await;
        assert_eq!(office.asked("taken-down").await, old, "gửi lại vẫn là yêu cầu cũ");
        refused(&office.approve("boss", &old).await, "tenant_read_only");
        decided(&office.reject("boss", &old).await, "rejected");
        let new = office.asked("taken-down").await;
        decided(&office.approve("boss", &new).await, "approved");
    })
    .await
    .unwrap();
}

// Tạm khoá khác chỉ đọc: không dấu nào vượt được, và yêu cầu còn nguyên khi khách mở lại.
#[tokio::test]
async fn khach_tam_khoa_van_chan_ca_duyet_lan_tu_choi() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let id = office.asked("taken-down").await;
        office.read_only(true).await;
        office.status("suspended").await;
        refused(&office.approve("boss", &id).await, "tenant_suspended");
        refused(&office.reject("boss", &id).await, "tenant_suspended");
        office.status("active").await;
        assert_eq!(office.state(&id).await, ("pending".to_owned(), Value::Null));
        decided(&office.approve("boss", &id).await, "approved");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn openapi_noi_dung_khi_nao_duyet_bi_chan() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let document = office.app.get("/api/v1/openapi.json").send().await.unwrap().json();
        let refusal = |what: &str| {
            let path = format!("/api/v1/kernel/approvals/{{id}}/{what}");
            let answer = &document["paths"][&path]["post"]["responses"]["403"]["description"];
            answer.as_str().unwrap().to_owned()
        };
        assert!(refusal("approve").contains("keeps waiting"), "{}", refusal("approve"));
        assert!(!refusal("approve").contains("can only be read"), "{}", refusal("approve"));
        assert!(!refusal("reject").contains("tenant_read_only"), "{}", refusal("reject"));
    })
    .await
    .unwrap();
}
