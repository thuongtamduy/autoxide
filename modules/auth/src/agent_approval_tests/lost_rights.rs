//! Người duyệt vừa mất quyền (hay vừa bị gán role cấm) sau lúc lệnh được xác thực, trước lúc nó ghi: lệnh đã duyệt không trao
//! lại quyền đó cho họ, và lời từ chối nói là vì người duyệt. `Principal` của lệnh đã duyệt chỉ kernel dựng được, nên lấy nó từ
//! một route của module giả rồi gọi thẳng service: đúng thứ tự cần xét mà không phải chạy đua.

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use uuid::Uuid;

use super::*;
use crate::role::RoleInput;

const RUN: Permission = Permission::new("probe.run", "Run the probe.");
const STRONG: &str = "auth.users.manage";

type Seen = Arc<Mutex<Option<Principal>>>;

struct Probe(Seen);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([RUN])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![run].with_state(self.0.clone()))
    }
}

/// Keep the caller of an approved command.
#[endpoint(
    post,
    path = "/run",
    permission = "probe.run",
    approval = "agent",
    responses((status = 200, description = "Kept.", body = Data<bool>))
)]
async fn run(State(seen): State<Seen>, principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&RUN)?;
    *seen.lock().unwrap() = Some(principal);
    Ok(Data { data: true })
}

fn rules(name: &str, permissions: &[&str], denies: &[&str]) -> RoleInput {
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    RoleInput {
        name: name.to_owned(),
        description: String::new(),
        permissions: owned(permissions),
        grants: Vec::new(),
        denies: owned(denies),
        requires_mfa: false,
    }
}

#[tokio::test]
async fn khong_trao_lai_quyen_nguoi_duyet_vua_mat() {
    const HELD: [&str; 2] = ["auth.roles.manage", "auth.users.read"];
    TestDatabase::run(async |test| {
        let seen = Seen::default();
        let probe = Probe(seen.clone());
        let shop = shop_built(test, |builder| builder.module(probe)).await;
        let (roles, tenant) = (&shop.services.roles, &shop.services.tenant);
        let make = async |input| roles.create(tenant, Actor::system(), input).await.unwrap().id;
        let manager = make(rules("manager", &HELD, &[])).await;
        let strong = make(rules("strong", &[STRONG], &[])).await;
        let twin = make(rules("twin", &[STRONG], &[])).await;
        let barred = make(rules("barred", &[], &[STRONG])).await;
        // Service của test không biết module giả: role mang permission của nó tạo qua app.
        let runner = shop.role("runner", &["probe.run"], json!([])).await.parse().unwrap();
        let eve = shop.person("eve", shop.root, &manager.to_string()).await;
        let hold = async |held: &[Uuid]| {
            roles.set_user_roles(tenant, Actor::system(), eve, held.to_vec()).await.unwrap();
        };
        hold(&[manager, strong, runner]).await;

        // Lệnh của agent do eve duyệt lúc eve còn đủ quyền.
        let agent = shop.agent(&shop.admin, &[&HELD[..], &[STRONG, "probe.run"]].concat()).await;
        let send = async |approval: Option<&str>| {
            let request = shop.app.post("/api/v1/probe/run").header("authorization", &agent);
            match approval {
                Some(id) => request.header("autoxide-approval", id).send().await.unwrap(),
                None => request.send().await.unwrap(),
            }
        };
        let asked = send(None).await.json();
        let id = asked["data"]["id"].as_str().unwrap_or_else(|| panic!("{asked}")).to_owned();
        let approve = format!("/api/v1/kernel/approvals/{id}/approve");
        let own = shop.sign_in("eve").await;
        let decided = shop.app.post(&approve).header("authorization", &own).send().await.unwrap();
        assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
        let ran = send(Some(&id)).await;
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
        let command = seen.lock().unwrap().take().unwrap();
        assert!(command.approval().is_some_and(|approval| approval.approved_by == eve));

        let narrow = |error: Error| assert_eq!(error.code(), "kernel.approval_too_narrow");
        // Vừa mất role `strong`: không gán lại, cả hai đường.
        hold(&[manager]).await;
        let give = vec![manager, twin];
        narrow(roles.set_user_roles_as(tenant, &command, eve, give.clone()).await.unwrap_err());
        let root = vec![(shop.root.as_uuid(), give)];
        narrow(roles.set_memberships(tenant, &command, eve, root).await.unwrap_err());
        // Role eve đang giữ: không thêm quyền đó vào.
        let wider = rules("manager", &[&HELD[..], &[STRONG]].concat(), &[]);
        narrow(roles.update_as(tenant, &command, manager, wider, None).await.unwrap_err());
        // Vừa bị gán role cấm: không gỡ.
        hold(&[manager, strong, barred]).await;
        let free = vec![manager, strong];
        narrow(roles.set_user_roles_as(tenant, &command, eve, free).await.unwrap_err());
        narrow(roles.delete_as(tenant, &command, barred, None).await.unwrap_err());
        // Còn đủ quyền lâu dài thì lệnh chạy.
        hold(&[manager, strong]).await;
        let give = vec![manager, strong, twin];
        roles.set_user_roles_as(tenant, &command, eve, give).await.unwrap();
    })
    .await
    .unwrap();
}
