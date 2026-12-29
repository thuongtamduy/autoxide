//! Quyền ở nút GỐC là phạm vi riêng (`Principal::require_at_root`): agent giữ permission ở gốc thì người duyệt cũng phải giữ
//! ở gốc, vì lúc duyệt kernel không biết lệnh có đòi gốc hay không; lệnh đã duyệt không tới được gốc nếu lúc xin agent chưa
//! tới. Permission theo nút lẫn không theo nút, cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use uuid::Uuid;

/// Không theo nút: grant ở nhánh có hiệu lực cả khách, trừ việc đòi gốc.
const KEEP: Permission = Permission::new("vault.keep", "Keep the vault.");
/// Theo nút.
const OPEN: Permission = ScopedPermission::new("vault.open", "Open boxes.").permission();

/// Seal the whole vault; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/seal",
    permission = "vault.keep",
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn seal(principal: Principal) -> Result<String, Error> {
    principal.require_at_root(&KEEP)?;
    Ok("sealed".to_owned())
}

/// Dust the vault, whichever unit the caller belongs to; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/dust",
    permission = "vault.keep",
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn dust(principal: Principal) -> Result<String, Error> {
    principal.require(&KEEP)?;
    Ok("dusted".to_owned())
}

/// Open every box of the tenant; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/open",
    permission = "vault.open",
    approval = "agent",
    responses((status = 200, description = "Done.", body = String))
)]
async fn open(principal: Principal) -> Result<String, Error> {
    principal.require_at_root(&OPEN)?;
    Ok("opened".to_owned())
}

struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").permissions([KEEP, OPEN])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![seal, dust, open])
    }
}

const SEAL: &str = "/api/v1/vault/seal";
const DUST: &str = "/api/v1/vault/dust";
const OPEN_ALL: &str = "/api/v1/vault/open";

fn unit(id: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(id))
}

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}

/// Giữ cả hai permission ở `org`.
fn holder(user: u128, org: OrgId, scope: Scope) -> Principal {
    let grants = [KEEP, OPEN].map(|held| (held.name().to_owned(), Grant::new(org, scope)));
    Principal::with_grants(Uuid::from_u128(user), grants)
}

fn robot(org: OrgId, scope: Scope) -> Principal {
    holder(9, org, scope).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent)
}

/// Cây: gốc → 71, 72. `robot`: agent của người dùng 9.
async fn app(test: &TestDatabase, robot: Principal) -> TestApp {
    let app = TestApp::builder(test)
        .principal("robot", robot)
        .principal("owner", holder(9, root(), Scope::Tenant))
        .principal("chief", holder(1, root(), Scope::Tenant))
        .principal("tree", holder(2, root(), Scope::Subtree))
        .principal("branch", holder(3, unit(71), Scope::Tenant))
        .principal("other", holder(4, unit(72), Scope::Tenant))
        .module(Vault)
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    for id in [71, 72] {
        OrgTree::insert(&write, DEFAULT_TENANT, unit(id), root(), 8).await.unwrap();
    }
    write.commit().await.unwrap();
    app
}

async fn ask(app: &TestApp, path: &str) -> String {
    let asked = app.post(path).token("robot").send().await.unwrap();
    assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    asked.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn approve(app: &TestApp, id: &str, who: &str) -> TestResponse {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    app.post(&path).token(who).send().await.unwrap()
}

async fn resend(app: &TestApp, path: &str, id: &str) -> TestResponse {
    app.post(path).token("robot").header("Autoxide-Approval", id).send().await.unwrap()
}

#[tokio::test]
async fn agent_o_goc_thi_nguoi_duyet_phai_o_goc() {
    TestDatabase::run(async |test| {
        let app = app(test, robot(root(), Scope::Tenant)).await;
        for path in [SEAL, DUST, OPEN_ALL] {
            let id = ask(&app, path).await;
            for who in ["branch", "other"] {
                let refused = approve(&app, &id, who).await;
                assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{path} {who}");
                assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope");
                // Hộp việc cũng không mời họ quyết.
                let inbox = app.get("/api/v1/kernel/work").token(who).send().await.unwrap().text();
                assert!(!inbox.contains(&id), "{path} {who}: {inbox}");
            }
            // Người giữ ở gốc: cả khách, cả cây, hay chính chủ agent trong phiên của họ.
            for who in ["chief", "tree", "owner"] {
                let id = ask(&app, path).await;
                let approved = approve(&app, &id, who).await;
                assert_eq!(approved.status_code(), StatusCode::OK, "{path} {}", approved.text());
                let ran = resend(&app, path, &id).await;
                assert_eq!(ran.status_code(), StatusCode::OK, "{path} {who}: {}", ran.text());
            }
        }
    })
    .await
    .unwrap();
}

// Agent không ở gốc thì không làm được việc đòi gốc: người ở nhánh vẫn duyệt được như trước, và duyệt không mở thêm gì.
#[tokio::test]
async fn agent_o_nhanh_thi_nguoi_o_nhanh_duyet_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test, robot(unit(71), Scope::Tenant)).await;
        let fenced = robot(root(), Scope::Tenant).with_fence(unit(71));
        for asking in [robot(unit(71), Scope::Tenant), fenced] {
            app.users().set("robot", asking);
            // Permission không theo nút: nhánh khác cũng giữ nó trên cả khách.
            for who in ["branch", "other", "chief"] {
                let id = ask(&app, DUST).await;
                let approved = approve(&app, &id, who).await;
                assert_eq!(approved.status_code(), StatusCode::OK, "{who} {}", approved.text());
                let ran = resend(&app, DUST, &id).await;
                assert_eq!(ran.status_code(), StatusCode::OK, "{who} {}", ran.text());
            }
            for path in [SEAL, OPEN_ALL] {
                let id = ask(&app, path).await;
                assert_eq!(approve(&app, &id, "branch").await.status_code(), StatusCode::OK);
                let refused = resend(&app, path, &id).await;
                assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
                assert_eq!(refused.json()["code"], "org_out_of_scope");
            }
        }
    })
    .await
    .unwrap();
}

// Agent lên gốc SAU khi người ở nhánh duyệt: lệnh chạy với phạm vi lúc xin, không tới gốc.
#[tokio::test]
async fn len_goc_sau_khi_duyet_thi_lenh_khong_toi_goc() {
    TestDatabase::run(async |test| {
        let app = app(test, robot(unit(71), Scope::Tenant)).await;
        for scope in [Scope::Tenant, Scope::Subtree, Scope::Own, Scope::Unit] {
            for path in [SEAL, OPEN_ALL] {
                app.users().set("robot", robot(unit(71), Scope::Tenant));
                let id = ask(&app, path).await;
                assert_eq!(approve(&app, &id, "branch").await.status_code(), StatusCode::OK);
                app.users().set("robot", robot(root(), scope));
                let refused = resend(&app, path, &id).await;
                assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{path} {scope:?}");
            }
        }
    })
    .await
    .unwrap();
}

// Người duyệt rời gốc trước khi agent gửi lại: không còn duyệt được lệnh đó.
#[tokio::test]
async fn nguoi_duyet_roi_goc_thi_luot_duyet_het_hieu_luc() {
    TestDatabase::run(async |test| {
        let app = app(test, robot(root(), Scope::Tenant)).await;
        for path in [SEAL, OPEN_ALL] {
            app.users().set("chief", holder(1, root(), Scope::Tenant));
            let id = ask(&app, path).await;
            assert_eq!(approve(&app, &id, "chief").await.status_code(), StatusCode::OK);
            app.users().set("chief", holder(1, unit(71), Scope::Tenant));
            let refused = resend(&app, path, &id).await;
            assert_eq!(refused.status_code(), StatusCode::CONFLICT, "{path} {}", refused.text());
            assert_eq!(refused.json()["code"], "kernel.approval_approver_revoked");
        }
    })
    .await
    .unwrap();
}
