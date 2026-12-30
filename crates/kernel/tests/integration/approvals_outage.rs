//! Database hỏng hay cạn kết nối đúng giữa chừng một bước duyệt: quyết định đã ghi thì không báo lỗi, lượt đã duyệt không mất
//! khi lệnh chưa chạy, yêu cầu nào cũng có job dọn nội dung. Chạy trên cả SQLite và Postgres.
//!
//! Chỗ hỏng dựng bằng thứ tự (giữ kết nối, đổi tên bảng rồi trả lại), không bằng giờ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mcp::Background;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, all_tenants, tool};
use sea_orm::{ConnAcquireErr, DbErr};
use serde_json::json;
use uuid::Uuid;

const ACT: &str = "probe.act";
// Theo đơn vị: phần chung của người gọi và lúc xin phải đọc cây tổ chức.
const PROBE_ACT: Permission = ScopedPermission::new(ACT, "Act on what you reach.").permission();

/// Act; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/act",
    permission = "probe.act",
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn act() -> String {
    "done".to_owned()
}

/// State of a work.
#[derive(Debug, serde::Serialize, autoxide_kernel::http::Schema)]
struct Work {
    /// `running`, `done` or `cancelled`.
    status: String,
}

/// Đếm số lần tool `probe.do` chạy thật.
struct Probe(Arc<AtomicUsize>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_ACT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![act])?;
        let ran = self.0.clone();
        let run = Tool::new("do", "Do it.", move |_: TenantContext, _: Principal, _: NoInput| {
            let ran = ran.clone();
            async move {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok::<_, Error>(true)
            }
        });
        let state = |name| {
            Tool::new(name, "State.", |_: TenantContext, _: Principal, _: NoInput| async {
                Ok::<_, Error>(Work { status: "running".to_owned() })
            })
            .requires(PROBE_ACT)
        };
        let background = Background::new("state", "status", |_| Some(json!({})))
            .working(&["running"])
            .completed(&["done"])
            .cancelled(&["cancelled"])
            .cancel_with("stop");
        // Lệnh huỷ không lấy được kết nối nào.
        let stop = Tool::new("stop", "Stop.", |_: TenantContext, _: Principal, _: NoInput| async {
            Err::<bool, _>(Error::from(DbErr::ConnectionAcquire(ConnAcquireErr::Timeout)))
        });
        context.tools(vec![
            run.requires(PROBE_ACT).requires_approval_over_mcp(),
            state("start").runs_in_background(background),
            state("state").read_only(),
            stop.requires(PROBE_ACT),
        ])
    }
}

fn unit(id: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(id))
}

/// Agent giữ quyền trên cả nhánh `branch`.
fn robot(branch: OrgId) -> Principal {
    let grant = Grant::new(branch, Scope::Subtree);
    Principal::with_grants(Uuid::from_u128(9), [(ACT.to_owned(), grant)])
        .via_api_key(Uuid::from_u128(10))
        .with_actor_kind(ActorKind::Agent)
}

async fn app(test: &TestDatabase, ran: Arc<AtomicUsize>) -> TestApp {
    built(test, ran, &[]).await
}

async fn built(test: &TestDatabase, ran: Arc<AtomicUsize>, more: &[(&str, &str)]) -> TestApp {
    more.iter()
        .fold(TestApp::builder(test), |app, (name, value)| app.setting(name, value))
        // Như SQLite: một kết nối ghi, ai lấy sau thì xếp hàng sau.
        .setting("AUTOXIDE_DATABASE_WRITE_CONNECTIONS", "1")
        .user("boss", 1, &[ACT])
        .principal("robot", robot(unit(77)))
        .module(Probe(ran))
        .build()
        .await
        .unwrap()
}

async fn send(app: &TestApp, approval: Option<&str>) -> TestResponse {
    let mut request = app.post("/api/v1/probe/act").token("robot");
    if let Some(id) = approval {
        request = request.header("Autoxide-Approval", id);
    }
    request.send().await.unwrap()
}

/// Agent xin chạy lệnh REST: id của yêu cầu.
async fn ask(app: &TestApp) -> String {
    let asked = send(app, None).await;
    assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    asked.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn approve(app: &TestApp, id: &str) {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    let answer = app.post(&path).token("boss").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

async fn status(app: &TestApp, id: &str) -> String {
    let read = app.get(&format!("/api/v1/kernel/approvals/{id}")).token("boss");
    read.send().await.unwrap().json()["data"]["status"].as_str().unwrap().to_owned()
}

async fn rename(app: &TestApp, from: &str, to: &str) {
    let tx = all_tenants(app.database()).begin_write().await.unwrap();
    tx.sql(&format!("ALTER TABLE {from} RENAME TO {to}")).execute().await.unwrap();
    tx.commit().await.unwrap();
}

// Đúng lúc quyết định vừa commit thì hết kết nối ghi: người duyệt vẫn được báo là đã duyệt. Câu trả lời mà cần thêm một kết nối
// thì chờ hết hạn rồi thành lỗi, dù quyết định đã có hiệu lực.
#[tokio::test]
async fn duyet_xong_thi_khong_can_them_ket_noi_de_tra_loi() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::default()).await;
        let id = ask(&app).await;
        // Luôn đứng trong hàng chờ kết nối duy nhất, nên được nó ngay sau transaction của lần duyệt; thấy đã duyệt thì giữ luôn.
        let hold = async {
            loop {
                let tx = all_tenants(app.database()).begin_write().await.unwrap();
                let read = tx.sql("SELECT status FROM kernel_approval_requests");
                let (status,) = read.all::<(String,)>().await.unwrap().remove(0);
                if status == "approved" {
                    let () = std::future::pending().await;
                }
                drop(tx);
            }
        };
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        // Không gửi `Idempotency-Key`: lưu kết quả theo key là một lần ghi khác, không thuộc bước duyệt.
        let decided = app.post(&path).token("boss").without_idempotency_key().send();
        let answer = tokio::select! {
            answer = decided => answer.unwrap(),
            () = hold => unreachable!(),
        };
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["status"], "approved", "{}", answer.text());
        assert_eq!(status(&app, &id).await, "approved");
    })
    .await
    .unwrap();
}

// Không đọc được cây tổ chức lúc dùng lượt đã duyệt: lệnh chưa chạy thì lượt còn nguyên, gửi lại là chạy, đúng một lần.
#[tokio::test]
async fn hong_truoc_khi_lenh_chay_thi_luot_duyet_con_nguyen() {
    TestDatabase::run(async |test| {
        let ran = Arc::new(AtomicUsize::new(0));
        let app = app(test, ran.clone()).await;
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&tx, DEFAULT_TENANT).await.unwrap();
        for (node, parent) in [(unit(77), root_of(DEFAULT_TENANT)), (unit(78), unit(77))] {
            OrgTree::insert(&tx, DEFAULT_TENANT, node, parent, 8).await.unwrap();
        }
        tx.commit().await.unwrap();

        let id = ask(&app).await;
        approve(&app, &id).await;
        let client = app.mcp("robot").await.unwrap();
        let call = async || {
            let answer = client.call_tool(tool("probe.do", json!({}))).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap())
        };
        let (_, waiting) = call().await;
        let over_mcp = waiting["approval"]["id"].as_str().unwrap().to_owned();
        approve(&app, &over_mcp).await;

        // Quyền của agent vừa hẹp lại: phần chung với lúc xin phải hỏi cây.
        app.users().set("robot", robot(unit(78)));
        rename(&app, "kernel_org_closure", "kernel_org_closure_away").await;
        let refused = send(&app, Some(&id)).await;
        assert!(refused.status_code().is_server_error(), "{}", refused.text());
        assert!(call().await.0);
        rename(&app, "kernel_org_closure_away", "kernel_org_closure").await;
        assert_eq!(status(&app, &id).await, "approved");
        assert_eq!(status(&app, &over_mcp).await, "approved");
        assert_eq!(ran.load(Ordering::SeqCst), 0);

        let done = send(&app, Some(&id)).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
        assert_eq!(send(&app, Some(&id)).await.json()["code"], "kernel.approval_invalid");
        let (failed, answer) = call().await;
        assert!(!failed, "{answer}");
        let (_, again) = call().await;
        assert_eq!(again["code"], "kernel.approval_pending", "{again}");
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

// Không xếp được job dọn nội dung thì yêu cầu cũng không được ghi: lần gửi lại ghi cả hai. Ghi mỗi yêu cầu thì lần gửi lại chỉ
// thấy nó đang chờ, và nội dung lệnh không bao giờ được dọn.
#[tokio::test]
async fn yeu_cau_nao_cung_co_job_don_noi_dung() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::default()).await;
        rename(&app, "kernel_jobs", "kernel_jobs_away").await;
        let refused = send(&app, None).await;
        assert!(refused.status_code().is_server_error(), "{}", refused.text());
        rename(&app, "kernel_jobs_away", "kernel_jobs").await;
        ask(&app).await;
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        let read = tx.sql("SELECT kind FROM kernel_jobs WHERE kind = 'kernel.clean_approvals'");
        assert_eq!(read.all::<(String,)>().await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

// Hết hạn chờ kết nối khi chưa ghi gì: 503 nói rõ là tạm, không phải 500; yêu cầu còn chờ và duyệt lại được.
#[tokio::test]
async fn het_ket_noi_thi_bao_ban_va_duyet_lai_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::default()).await;
        let id = ask(&app).await;
        let short = [("AUTOXIDE_DATABASE_WAIT_SECONDS", "3")];
        let hurried = built(test, Arc::default(), &short).await;
        // Giữ kết nối ghi duy nhất cho tới khi có câu trả lời.
        let held = all_tenants(hurried.database()).begin_write().await.unwrap();
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let busy = hurried.post(&path).token("boss").send().await.unwrap();
        assert_eq!(busy.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", busy.text());
        assert_eq!(busy.json()["code"], "database_busy", "{}", busy.text());
        assert_eq!(busy.header("retry-after"), "5");
        drop(held);
        assert_eq!(status(&app, &id).await, "pending");
        approve(&app, &id).await;
        assert_eq!(status(&app, &id).await, "approved");
    })
    .await
    .unwrap();
}

// `tasks/cancel` mà lệnh huỷ hết hạn chờ kết nối: client nhận lỗi nói database bận, không phải lời xác nhận đã huỷ.
#[tokio::test]
async fn huy_viec_nen_luc_database_ban_khong_bao_da_huy() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::default()).await;
        let tasks = json!({"extensions": {"io.modelcontextprotocol/tasks": {}}});
        let client = app.mcp("boss").await.unwrap().with_client_capabilities(tasks);
        let start = json!({"name": "probe.start", "arguments": {}});
        let started = client.request("tools/call", start).await.unwrap();
        let cancel = json!({"taskId": started["taskId"]});
        let refused = client.request("tasks/cancel", cancel).await.unwrap_err();
        assert!(refused.to_string().contains("The database is busy"), "{refused}");
    })
    .await
    .unwrap();
}
