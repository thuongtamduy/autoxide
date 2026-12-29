//! Quyết và đọc yêu cầu duyệt trên dữ liệu mới nhất: bản sao đọc trễ không làm hỏng lần duyệt hay nới phạm vi người duyệt;
//! lệnh của agent đã duyệt mà quá hạn đọc là `expired`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::approvals::{NewApproval, raise};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::json;
use uuid::Uuid;

// Permission theo đơn vị: phạm vi của agent mới có nghĩa (permission không theo đơn vị thì có ở đâu cũng là cả khách).
const ACT: &str = "probe.act";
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

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_ACT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![act])
    }
}

fn robot() -> Principal {
    Principal::new(Uuid::from_u128(9), [ACT.to_owned()])
        .via_api_key(Uuid::from_u128(10))
        .with_actor_kind(ActorKind::Agent)
}

/// Agent phạm vi cả khách, người có quyền cả khách, và quản lý chỉ một đơn vị.
async fn app(test: &TestDatabase) -> TestApp {
    let unit = OrgId::from_uuid(Uuid::from_u128(77));
    let manager = Principal::with_grants(
        Uuid::from_u128(2),
        [(ACT.to_owned(), Grant::new(unit, Scope::Unit))],
    );
    TestApp::builder(test)
        .user("boss", 1, &[ACT])
        .principal("manager", manager)
        .principal("robot", robot())
        .module(Probe)
        .build()
        .await
        .unwrap()
}

/// Agent gửi một lệnh cần duyệt: id của yêu cầu.
async fn ask(app: &TestApp) -> String {
    let asked = app.post("/api/v1/probe/act").token("robot").send().await.unwrap();
    assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    asked.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn decide(app: &TestApp, who: &str, id: &str, decision: &str) -> TestResponse {
    let request = app.post(&format!("/api/v1/kernel/approvals/{id}/{decision}")).token(who);
    let request =
        if decision == "reject" { request.json(json!({"reason": "no"})) } else { request };
    request.send().await.unwrap()
}

// Bản sao đọc chưa có yêu cầu vừa ghi: người quyết được vẫn quyết được ngay, và phạm vi của agent vẫn được kiểm.
#[tokio::test]
async fn quyet_ngay_sau_khi_xin_du_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        for (decision, done) in [("approve", "approved"), ("reject", "rejected")] {
            let id = ask(&app).await;
            let refused = decide(&app, "manager", &id, decision).await;
            assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
            assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope");
            let decided = decide(&app, "boss", &id, decision).await;
            assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
            assert_eq!(decided.json()["data"]["status"], done);
        }
    })
    .await
    .unwrap();
}

// Bản sao đọc còn thấy yêu cầu đang chờ: quyết lần hai nói đúng trạng thái thật, không phải "không còn chờ (đang chờ)".
#[tokio::test]
async fn quyet_lan_hai_noi_dung_trang_thai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = ask(&app).await;
        test.freeze_reads(app.database()).await.unwrap();
        assert_eq!(decide(&app, "boss", &id, "approve").await.status_code(), StatusCode::OK);
        for decision in ["approve", "reject"] {
            let again = decide(&app, "boss", &id, decision).await;
            assert_eq!(again.status_code(), StatusCode::CONFLICT, "{}", again.text());
            let problem = again.json();
            assert_eq!(problem["code"], "kernel.approval_decided", "{problem}");
            let text = again.text();
            assert!(text.contains("`approved`") && !text.contains("`pending`"), "{text}");
        }
    })
    .await
    .unwrap();
}

// Lệnh của agent đã duyệt mà quá hạn không chạy được nữa: đọc là `expired` ở một yêu cầu và ở cả hai bộ lọc. Yêu cầu do
// module tạo thì quyết định đứng mãi: vẫn `approved`.
#[tokio::test]
async fn lenh_da_duyet_qua_han_doc_la_het_han() {
    TestDatabase::run(async |test| {
        test.clock().set(Timestamp::from_utc(2030, 1, 7, 8, 0, 0).unwrap());
        let app = app(test).await;
        let command = ask(&app).await;
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let asked = NewApproval::new(
            "probe.change",
            "1",
            "Change it",
            Uuid::from_u128(5),
            vec![ACT.to_owned()],
        );
        let raised = raise(&write, &tenant, asked).await.unwrap().to_string();
        write.commit().await.unwrap();
        for id in [&command, &raised] {
            let approved = decide(&app, "boss", id, "approve").await;
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        }
        let status = async |id: &str| {
            let path = format!("/api/v1/kernel/approvals/{id}");
            let read = app.get(&path).token("boss").send().await.unwrap().json();
            read["data"]["status"].as_str().unwrap().to_owned()
        };
        let listed = async |filter: &str| {
            let path = format!("/api/v1/kernel/approvals?status={filter}&order=asc");
            let page = app.get(&path).token("boss").send().await.unwrap().json();
            let items = page["data"].as_array().unwrap();
            items
                .iter()
                .map(|item| {
                    assert_eq!(item["status"], filter, "{item}");
                    item["id"].as_str().unwrap().to_owned()
                })
                .collect::<Vec<_>>()
        };
        let mut both = vec![command.clone(), raised.clone()];
        both.sort();

        // Một giây trước hạn: còn dùng được.
        test.clock().advance(Duration::from_secs(24 * 3600 - 1));
        assert_eq!(status(&command).await, "approved");
        assert_eq!(listed("approved").await, both);
        assert!(listed("expired").await.is_empty());

        // Đúng hạn: lần gửi lại bị từ chối, danh sách nói vì sao.
        test.clock().advance(Duration::from_secs(1));
        assert_eq!(status(&command).await, "expired");
        assert_eq!(status(&raised).await, "approved");
        assert_eq!(listed("approved").await, [raised]);
        assert_eq!(listed("expired").await, vec![command.clone()]);
        let late = decide(&app, "boss", &command, "approve").await;
        assert_eq!(late.json()["code"], "kernel.approval_decided", "{}", late.text());
        assert!(late.text().contains("`expired`"), "{}", late.text());
    })
    .await
    .unwrap();
}
