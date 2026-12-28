//! Lệnh của agent đã duyệt chỉ chạy khi người duyệt vẫn còn duyệt được nó: tài khoản còn hoạt động, còn đủ quyền, đủ rộng.
//! Mất rồi thì 409 `kernel.approval_approver_revoked`, lượt duyệt hết hiệu lực, agent xin lại được.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{
    AccessPath, ActorKind, Grant, Permission, Principal, Scope, ScopedPermission,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use uuid::Uuid;

const ACT: &str = "lever.act";
const LEVER_ACT: Permission = ScopedPermission::new(ACT, "Act on what you reach.").permission();
const PULL: &str = "/api/v1/lever/pull";
const OWN: &str = "/api/v1/lever/own";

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

/// Something of the caller's own; an AI agent's call waits for its owner.
#[endpoint(
    post,
    path = "/own",
    signed_in,
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn own() -> String {
    "done".to_owned()
}

struct Lever;

impl Module for Lever {
    fn manifest(&self) -> Manifest {
        Manifest::new("lever", "").permissions([LEVER_ACT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![pull, own])
    }
}

fn person(id: u128) -> Principal {
    Principal::new(Uuid::from_u128(id), [ACT.to_owned()])
}

/// Người chỉ giữ quyền ở một đơn vị: hẹp hơn agent (cả khách).
fn unit_only(id: u128) -> Principal {
    let unit = OrgId::from_uuid(Uuid::from_u128(77));
    Principal::with_grants(Uuid::from_u128(id), [(ACT.to_owned(), Grant::new(unit, Scope::Unit))])
}

async fn app(test: &TestDatabase) -> TestApp {
    let robot = person(9).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent);
    TestApp::builder(test)
        .principal("boss", person(1))
        .principal("owner", person(9))
        .principal("robot", robot)
        .principal("support", person(3).with_access(AccessPath::Support(Uuid::from_u128(30))))
        .principal("parent", person(4).with_access(AccessPath::Delegation(Uuid::from_u128(40))))
        .module(Lever)
        .build()
        .await
        .unwrap()
}

/// Agent gửi `path` và `who` duyệt: id của yêu cầu.
async fn approved(app: &TestApp, path: &str, who: &str) -> String {
    let asked = app.post(path).token("robot").send().await.unwrap();
    assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    let approved = app.post(&path).token(who).send().await.unwrap();
    assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
    id
}

async fn send(app: &TestApp, path: &str, id: &str) -> TestResponse {
    app.post(path).token("robot").header("Autoxide-Approval", id).send().await.unwrap()
}

#[tokio::test]
async fn nguoi_duyet_mat_quyen_thi_lenh_khong_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Khoá / xoá tài khoản, mất quyền, còn quyền nhưng hẹp hơn agent.
        let losses: [Option<Principal>; 3] =
            [None, Some(Principal::new(Uuid::from_u128(1), [])), Some(unit_only(1))];
        for loss in losses {
            let id = approved(&app, PULL, "boss").await;
            match loss {
                Some(less) => app.users().set("boss", less),
                None => app.users().remove("boss"),
            }
            let refused = send(&app, PULL, &id).await;
            assert_eq!(refused.status_code(), StatusCode::CONFLICT, "{}", refused.text());
            assert_eq!(refused.json()["code"], "kernel.approval_approver_revoked");
            // Lượt duyệt không cho đúng lệnh này thì vẫn là "không hợp lệ", không nói gì về người duyệt.
            let other = send(&app, OWN, &id).await;
            assert_eq!(other.json()["code"], "kernel.approval_invalid", "{}", other.text());
            // Làm theo lời lỗi: gửi lại không kèm header là một yêu cầu MỚI.
            let again = app.post(PULL).token("robot").send().await.unwrap();
            assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
            assert_ne!(again.json()["data"]["id"], id.as_str());
            // Lượt duyệt đó hết hiệu lực hẳn: người duyệt có lại quyền cũng không sống lại (agent đã được bảo xin lượt khác,
            // hai lượt cho một ý định thì lệnh chạy hai lần).
            app.users().set("boss", person(1));
            let dead = send(&app, PULL, &id).await;
            assert_eq!(dead.json()["code"], "kernel.approval_invalid", "{}", dead.text());
            let read = app.get(&format!("/api/v1/kernel/approvals/{id}")).token("boss");
            assert_eq!(read.send().await.unwrap().json()["data"]["status"], "expired");
            let expired = app.get("/api/v1/kernel/approvals?status=expired").token("boss");
            let expired = expired.send().await.unwrap().json();
            assert!(expired["data"].as_array().unwrap().iter().any(|item| item["id"] == id));
            // Lượt mới thì chạy, đúng một lần.
            let fresh = approved(&app, PULL, "boss").await;
            assert_eq!(fresh, again.json()["data"]["id"].as_str().unwrap());
            let ran = send(&app, PULL, &fresh).await;
            assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
            let twice = send(&app, PULL, &fresh).await;
            assert_eq!(twice.json()["code"], "kernel.approval_invalid", "{}", twice.text());
        }
    })
    .await
    .unwrap();
}

// Người vào từ khách khác không có quyền thường trực ở đây để hỏi lại: quyết định của họ đứng (giới hạn có chủ ý).
#[tokio::test]
async fn nguoi_duyet_vao_tu_khach_khac_khong_bi_hoi_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for who in ["support", "parent"] {
            let id = approved(&app, PULL, who).await;
            app.users().remove(who);
            let ran = send(&app, PULL, &id).await;
            assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
        }
    })
    .await
    .unwrap();
}

// Lệnh không đòi permission: người duyệt là chính chủ của agent (kể cả người dùng cuối, không có quyền thường trực nào để
// hỏi). Credential của họ vừa xác thực là đủ.
#[tokio::test]
async fn lenh_cua_chinh_chu_khong_doi_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = approved(&app, OWN, "owner").await;
        app.users().remove("owner");
        let ran = send(&app, OWN, &id).await;
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
    })
    .await
    .unwrap();
}

// Bản sao đọc chưa có lần duyệt: lệnh vẫn chạy ngay, và người duyệt mất quyền vẫn bị chặn.
#[tokio::test]
async fn dung_ban_duyet_ngay_du_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        let id = approved(&app, PULL, "boss").await;
        app.users().remove("boss");
        let refused = send(&app, PULL, &id).await;
        assert_eq!(
            refused.json()["code"],
            "kernel.approval_approver_revoked",
            "{}",
            refused.text()
        );
        app.users().set("boss", person(1));
        let id = approved(&app, PULL, "boss").await;
        let ran = send(&app, PULL, &id).await;
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
    })
    .await
    .unwrap();
}

// Gửi song song bằng một lượt mà người duyệt đã mất quyền: không lần nào chạy, và không lần nào làm lượt đó dùng lại được.
#[tokio::test]
async fn gui_song_song_khi_nguoi_duyet_mat_quyen_khong_lan_nao_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = approved(&app, PULL, "boss").await;
        app.users().remove("boss");
        let sent = futures_util::future::join_all((0..8).map(|_| send(&app, PULL, &id))).await;
        let codes: Vec<String> = sent
            .iter()
            .map(|sent| {
                assert_eq!(sent.status_code(), StatusCode::CONFLICT, "{}", sent.text());
                sent.json()["code"].as_str().unwrap().to_owned()
            })
            .collect();
        assert!(codes.iter().any(|code| code == "kernel.approval_approver_revoked"), "{codes:?}");
        app.users().set("boss", person(1));
        let dead = send(&app, PULL, &id).await;
        assert_eq!(dead.json()["code"], "kernel.approval_invalid", "{}", dead.text());
    })
    .await
    .unwrap();
}

// Đơn vị vừa chuyển từ nhánh A sang nhánh B mà bản sao đọc chưa thấy: xét theo cây MỚI, cả lúc quyết lẫn lúc dùng lượt duyệt.
#[tokio::test]
async fn don_vi_vua_chuyen_nhanh_xet_theo_cay_moi() {
    TestDatabase::run(async |test| {
        let [unit, branch_a, branch_b] =
            [71, 72, 73].map(|id| OrgId::from_uuid(Uuid::from_u128(id)));
        let head = |id: u128, branch: OrgId| {
            let grant = Grant::new(branch, Scope::Subtree);
            Principal::with_grants(Uuid::from_u128(id), [(ACT.to_owned(), grant)])
        };
        let robot =
            head(9, unit).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .principal("head_a", head(1, branch_a))
            .principal("head_b", head(2, branch_b))
            .principal("robot", robot)
            .module(Lever)
            .build()
            .await
            .unwrap();
        let tenants = autoxide_testkit::all_tenants(app.database());
        let write = tenants.begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        let root = root_of(DEFAULT_TENANT);
        for (node, parent) in [(branch_a, root), (branch_b, root), (unit, branch_a)] {
            OrgTree::insert(&write, DEFAULT_TENANT, node, parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let before = approved(&app, PULL, "head_a").await;
        test.freeze_reads(app.database()).await.unwrap();
        let write = tenants.begin_write().await.unwrap();
        OrgTree::move_subtree(&write, DEFAULT_TENANT, unit, branch_b, 8).await.unwrap();
        write.commit().await.unwrap();

        // Lượt nhánh A đã duyệt: nhánh A không còn phủ đơn vị đó.
        let refused = send(&app, PULL, &before).await;
        assert_eq!(
            refused.json()["code"],
            "kernel.approval_approver_revoked",
            "{}",
            refused.text()
        );
        // Yêu cầu mới: nhánh A không quyết được nữa, nhánh B quyết được, và lệnh chạy.
        let asked = app.post(PULL).token("robot").send().await.unwrap();
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let refused = app.post(&path).token("head_a").send().await.unwrap();
        assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope", "{}", refused.text());
        let decided = app.post(&path).token("head_b").send().await.unwrap();
        assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
        let ran = send(&app, PULL, &id).await;
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
    })
    .await
    .unwrap();
}
