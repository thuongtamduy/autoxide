//! Lệnh agent đã duyệt chạy trong phạm vi agent có LÚC XIN: chủ key được nới quyền trong lúc chờ
//! duyệt (một nhánh → cả khách) thì lần gửi lại với `Autoxide-Approval` vẫn chỉ với tới nhánh đã được duyệt; permission
//! khác của lệnh giữ nguyên như hiện tại.

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, root_of};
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
            .user("owner", 2, &["reach.act"])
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
            "the command runs within the branch approved, other permissions as they are now"
        );
    })
    .await
    .unwrap();
}
