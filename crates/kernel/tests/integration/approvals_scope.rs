//! Lệnh agent đã duyệt chạy trong phạm vi agent có LÚC XIN: chủ key được nới quyền trong lúc chờ
//! duyệt (một nhánh → cả khách) thì lần gửi lại với `Autoxide-Approval` vẫn chỉ với tới nhánh đã được duyệt; permission
//! khác còn đúng phần người duyệt cũng có.

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const REACH_ACT: Permission =
    ScopedPermission::new("reach.act", "Act on every record you reach.").permission();
const REACH_OTHER: Permission = Permission::new("reach.other", "Something else.");

/// Act on every record the caller reaches; an AI agent's call waits for approval. Answers the reach it ran with.
#[endpoint(
    post,
    path = "/act",
    permission = "reach.act",
    approval = "agent",
    responses((status = 200, description = "The reach the command ran with.", body = String))
)]
async fn act(principal: Principal) -> String {
    let grants = |name: &str| {
        principal
            .grant_map()
            .and_then(|map| map.get(name))
            .map(|grants| {
                grants
                    .iter()
                    .map(|grant| format!("{:?}@{}", grant.scope, grant.org))
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default()
            .join(",")
    };
    format!("act={};other={}", grants("reach.act"), grants("reach.other"))
}

struct Reach;

impl Module for Reach {
    fn manifest(&self) -> Manifest {
        Manifest::new("reach", "").permissions([REACH_ACT, REACH_OTHER])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        let routes: Routes = routes![act];
        context.routes(routes)
    }
}

#[tokio::test]
async fn gui_lai_lenh_da_duyet_chay_trong_pham_vi_luc_xin() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let agent = |act: Grant| {
            Principal::with_grants(
                Uuid::from_u128(1),
                [
                    ("reach.act".to_owned(), act),
                    ("reach.other".to_owned(), Grant::new(root, Scope::Tenant)),
                ],
            )
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            .user("owner", 2, &["reach.act", "reach.other"])
            .user("few", 3, &["reach.act"])
            // Cùng người, cùng key: lúc xin chỉ ở một nhánh, lúc gửi lại đã được nới ra cả khách.
            .principal("asked", agent(Grant::new(branch, Scope::Subtree)))
            .principal("widened", agent(Grant::new(root, Scope::Tenant)))
            .module(Reach)
            .build()
            .await
            .unwrap();
        let key = Uuid::now_v7().to_string();
        let asked = app
            .post("/api/v1/reach/act")
            .token("asked")
            .header("Idempotency-Key", &key)
            .send()
            .await
            .unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("owner")
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());

        let ran = app
            .post("/api/v1/reach/act")
            .token("widened")
            .header("Idempotency-Key", &key)
            .header("Autoxide-Approval", &id)
            .send()
            .await
            .unwrap();
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
        assert_eq!(
            ran.text(),
            format!("act=Subtree@{branch};other=Tenant@{root}"),
            "the command runs within the branch approved, other permissions as both hold them"
        );

        // Người duyệt không có `reach.other`: lệnh chạy không có nó.
        let asked = app.post("/api/v1/reach/act").token("asked").send().await.unwrap();
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let approve = format!("/api/v1/kernel/approvals/{id}/approve");
        let approved = app.post(&approve).token("few").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        let ran = app.post("/api/v1/reach/act").token("asked").header("Autoxide-Approval", &id);
        let ran = ran.send().await.unwrap();
        assert_eq!(ran.text(), format!("act=Subtree@{branch};other="));
    })
    .await
    .unwrap();
}

// Đơn vị vừa chuyển nhánh, quyền của agent cũng vừa đổi, bản sao đọc chưa thấy lần chuyển: phần chung giữa phạm vi lúc xin và
// phạm vi bây giờ tính theo cây MỚI (ở cả hai ca là không còn gì), không phải theo cây cũ (còn cả đơn vị đó).
#[tokio::test]
async fn xin_ca_nhanh_nay_chi_con_don_vi_vua_chuyen_di() {
    reach_after_move(BRANCH, UNIT).await;
}

#[tokio::test]
async fn xin_mot_don_vi_nay_giu_nhanh_no_vua_roi() {
    reach_after_move(UNIT, BRANCH).await;
}

/// `UNIT` starts inside `BRANCH`.
const UNIT: u128 = 81;
const BRANCH: u128 = 82;

/// An agent asks holding `asked`; approved; then `UNIT` leaves `BRANCH`, the agent holds `now` instead, and the read
/// replica has not seen the move: nothing is left in common, so the command is refused (by the old tree it would run).
async fn reach_after_move(asked: u128, now: u128) {
    let org = |id: u128| OrgId::from_uuid(Uuid::from_u128(id));
    let (unit, from, to) = (org(UNIT), org(BRANCH), org(83));
    let agent = |held: u128| {
        let grant = Grant::new(org(held), Scope::Subtree);
        Principal::with_grants(Uuid::from_u128(1), [("reach.act".to_owned(), grant)])
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent)
    };
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("owner", 2, &["reach.act"])
            .principal("robot", agent(asked))
            .module(Reach)
            .build()
            .await
            .unwrap();
        let tenants = autoxide_testkit::all_tenants(app.database());
        let write = tenants.begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        let root = root_of(DEFAULT_TENANT);
        for (node, parent) in [(from, root), (to, root), (unit, from)] {
            OrgTree::insert(&write, DEFAULT_TENANT, node, parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let request = app.post("/api/v1/reach/act").token("robot").send().await.unwrap();
        let id = request.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let approved = app.post(&path).token("owner").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());

        test.freeze_reads(app.database()).await.unwrap();
        let write = tenants.begin_write().await.unwrap();
        OrgTree::move_subtree(&write, DEFAULT_TENANT, unit, to, 8).await.unwrap();
        write.commit().await.unwrap();
        app.users().set("robot", agent(now));
        let ran = app.post("/api/v1/reach/act").token("robot").header("Autoxide-Approval", &id);
        let ran = ran.send().await.unwrap();
        assert_eq!(ran.status_code(), StatusCode::FORBIDDEN, "{}", ran.text());
        assert_eq!(ran.json()["code"], "kernel.approval_too_narrow");
    })
    .await
    .unwrap();
}
