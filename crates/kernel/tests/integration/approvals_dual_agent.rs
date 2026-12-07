//! Lệnh vừa cần duyệt khi agent gọi (`x-approval: agent`) vừa cần người thứ hai (bước 54 P7), cả SQLite và Postgres:
//! agent không kẹt — header `Autoxide-Approval` nêu cả hai yêu cầu; lệnh còn chờ người thứ hai thì bản duyệt agent được
//! trả lại để gửi lại cùng bản duyệt của người thứ hai; lệnh chạy đúng một lần.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::{DualControl, PermissionCatalog};
use autoxide_kernel::unstable::approvals::{
    NamedApprovals, SecondPerson, SecondPersonCheck, second_person, waiting,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use axum::response::{IntoResponse, Response};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

const PAY: Permission = Permission::new("twin.pay", "Pay a supplier.");
const APPROVE: Permission = Permission::new("twin.approve", "Approve paying a supplier.");

static RUNS: AtomicUsize = AtomicUsize::new(0);
// Lần chạy của agent bài đồng thời (người dùng 11): hai bài chạy song song không đếm lẫn của nhau.
static CONCURRENT_RUNS: AtomicUsize = AtomicUsize::new(0);
// Danh mục permission của app (có lệnh hai người), lấy trong `start`.
static CATALOG: OnceLock<PermissionCatalog> = OnceLock::new();

fn catalog() -> PermissionCatalog {
    CATALOG.get().cloned().unwrap()
}

/// Pay a supplier; an AI agent's call waits for approval, and every call waits for a second person.
#[endpoint(
    post,
    path = "/pay",
    permission = "twin.pay",
    approval = "agent",
    responses(
        (status = 200, description = "Paid.", body = String),
        (status = 202, description = "Waits for a second person.", body = String),
    )
)]
async fn pay(
    tenant: TenantContext,
    principal: Principal,
    named: NamedApprovals,
) -> Result<Response, Error> {
    principal.require(&PAY)?;
    let write = tenant.db().begin_write().await?;
    let check =
        SecondPersonCheck::new("twin.pay", "supplier-7", "Pay supplier 7").approvals(named.0);
    let decided = second_person(&write, &tenant, &catalog(), &principal, check).await?;
    write.commit().await?;
    match decided {
        SecondPerson::Pending(id) => waiting(&tenant, id).await,
        _ => {
            let counter =
                if principal.user_id() == Uuid::from_u128(11) { &CONCURRENT_RUNS } else { &RUNS };
            counter.fetch_add(1, Ordering::SeqCst);
            Ok("paid".into_response())
        }
    }
}

struct Twin;

impl Module for Twin {
    fn manifest(&self) -> Manifest {
        Manifest::new("twin", "")
            .permissions([PAY, APPROVE])
            .dual_control([DualControl::new("twin.pay", "Pay.", &APPROVE)])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        let _ = CATALOG.set(context.permissions().clone());
        let routes: Routes = routes![pay];
        context.routes(routes)
    }
}

#[tokio::test]
async fn agent_goi_lenh_hai_nguoi_khong_ket() {
    TestDatabase::run(async |test| {
        RUNS.store(0, Ordering::SeqCst);
        let agent = Principal::new(Uuid::from_u128(1), ["twin.pay".to_owned()])
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("owner", 2, &["twin.pay"])
            .user("checker", 3, &["twin.approve"])
            .principal("agent", agent)
            .module(Twin)
            .build()
            .await
            .unwrap();
        let key = Uuid::now_v7().to_string();
        let send = async |approvals: Option<String>| {
            let mut request =
                app.post("/api/v1/twin/pay").token("agent").header("Idempotency-Key", &key);
            if let Some(approvals) = &approvals {
                request = request.header("Autoxide-Approval", approvals);
            }
            request.send().await.unwrap()
        };
        let approve = async |who: &str, id: &str| {
            let answer = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token(who)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };

        // 1. Agent gọi: chờ duyệt lệnh agent.
        let first = send(None).await;
        assert_eq!(first.status_code(), StatusCode::ACCEPTED, "{}", first.text());
        let agent_id = first.json()["data"]["id"].as_str().unwrap().to_owned();
        approve("owner", &agent_id).await;
        // 2. Gửi lại với bản duyệt agent: lệnh chờ người thứ hai (chưa chạy).
        let second = send(Some(agent_id.clone())).await;
        assert_eq!(second.status_code(), StatusCode::ACCEPTED, "{}", second.text());
        let dual_id = second.json()["data"]["id"].as_str().unwrap().to_owned();
        assert_ne!(dual_id, agent_id);
        assert_eq!(second.json()["data"]["kind"], "kernel.dual_control", "{}", second.text());
        assert_eq!(RUNS.load(Ordering::SeqCst), 0);
        // Gửi lại nhiều lần (chỉ bản duyệt agent, hay cả hai khi người thứ hai chưa duyệt): vẫn đúng một yêu cầu chờ,
        // bản duyệt agent không mất.
        for approvals in [agent_id.clone(), format!("{agent_id}, {dual_id}")] {
            let again = send(Some(approvals)).await;
            assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
            assert_eq!(again.json()["data"]["id"], dual_id.as_str(), "{}", again.text());
        }
        assert_eq!(RUNS.load(Ordering::SeqCst), 0);
        approve("checker", &dual_id).await;
        // 3. Gửi lại nêu cả hai: chạy đúng một lần.
        let third = send(Some(format!("{agent_id}, {dual_id}"))).await;
        assert_eq!(third.status_code(), StatusCode::OK, "{}", third.text());
        assert_eq!(third.text(), "paid");
        assert_eq!(RUNS.load(Ordering::SeqCst), 1);
        // Gửi lại lần nữa (cùng key: trả lại kết quả cũ; key mới: bản duyệt đã dùng): không chạy lần hai.
        let _ = send(Some(format!("{agent_id}, {dual_id}"))).await;
        let fresh = app
            .post("/api/v1/twin/pay")
            .token("agent")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .header("Autoxide-Approval", &format!("{agent_id}, {dual_id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(fresh.status_code(), StatusCode::CONFLICT, "{}", fresh.text());
        assert_eq!(RUNS.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

// Bản duyệt agent bị nhiều request cùng nêu một lúc (`give_back` chạy xen với lần dùng khác), cả SQLite và Postgres:
// lúc chờ người thứ hai, mỗi request là "chờ" (202) hay "bản duyệt đang được dùng" (409) — bản duyệt không mất; khi đủ
// hai bản duyệt, đúng một request chạy lệnh.
#[tokio::test]
async fn hai_request_cung_mot_ban_duyet_agent() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(11), ["twin.pay".to_owned()])
            .via_api_key(Uuid::from_u128(19))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("owner", 12, &["twin.pay"])
            .user("checker", 13, &["twin.approve"])
            .principal("agent", agent)
            .module(Twin)
            .build()
            .await
            .unwrap();
        // Key khác nhau: mỗi request đi qua lớp duyệt thật (cùng key thì lớp idempotency chặn trước).
        let send = async |approvals: Option<String>| {
            let mut request = app
                .post("/api/v1/twin/pay")
                .token("agent")
                .header("Idempotency-Key", &Uuid::now_v7().to_string());
            if let Some(approvals) = &approvals {
                request = request.header("Autoxide-Approval", approvals);
            }
            request.send().await.unwrap()
        };
        let approve = async |who: &str, id: &str| {
            let answer = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token(who)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        let status_of = async |id: &str| {
            let answer = app
                .get(&format!("/api/v1/kernel/approvals/{id}"))
                .token("owner")
                .send()
                .await
                .unwrap();
            answer.json()["data"]["status"].as_str().unwrap().to_owned()
        };
        let first = send(None).await;
        assert_eq!(first.status_code(), StatusCode::ACCEPTED, "{}", first.text());
        let agent_id = first.json()["data"]["id"].as_str().unwrap().to_owned();
        approve("owner", &agent_id).await;
        let started = CONCURRENT_RUNS.load(Ordering::SeqCst);

        // Chưa có người thứ hai: bốn request cùng nêu bản duyệt agent.
        let answers =
            futures_util::future::join_all((0..4).map(|_| send(Some(agent_id.clone())))).await;
        let mut dual = None;
        for answer in &answers {
            match answer.status_code() {
                StatusCode::ACCEPTED => {
                    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
                    assert_eq!(
                        dual.get_or_insert(id.clone()),
                        &id,
                        "đúng một yêu cầu người thứ hai"
                    );
                }
                StatusCode::CONFLICT => {
                    assert_eq!(
                        answer.json()["code"],
                        "kernel.approval_invalid",
                        "{}",
                        answer.text()
                    );
                }
                other => panic!("{other}: {}", answer.text()),
            }
        }
        let dual = dual.expect("ít nhất một request tới được lệnh");
        assert_eq!(
            status_of(&agent_id).await,
            "approved",
            "bản duyệt agent được trả lại, không mất"
        );
        assert_eq!(CONCURRENT_RUNS.load(Ordering::SeqCst), started);

        // Đủ hai bản duyệt: bốn request cùng lúc, đúng một chạy.
        approve("checker", &dual).await;
        let both = format!("{agent_id}, {dual}");
        let answers =
            futures_util::future::join_all((0..4).map(|_| send(Some(both.clone())))).await;
        let ran = answers.iter().filter(|answer| answer.status_code() == StatusCode::OK).count();
        assert_eq!(ran, 1, "{:?}", answers.iter().map(|answer| answer.text()).collect::<Vec<_>>());
        for answer in answers.iter().filter(|answer| answer.status_code() != StatusCode::OK) {
            assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{}", answer.text());
        }
        assert_eq!(CONCURRENT_RUNS.load(Ordering::SeqCst), started + 1);
        assert_eq!(status_of(&agent_id).await, "used");
    })
    .await
    .unwrap();
}
