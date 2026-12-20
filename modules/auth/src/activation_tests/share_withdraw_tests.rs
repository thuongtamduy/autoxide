//! Quyền tạm kết thúc sớm thì chia sẻ người đó làm lúc giữ quyền tạm bị rút ngay (không đợi hạn của quyền tạm): khi
//! tự kết thúc, khi bị gỡ membership đủ điều kiện, khi tài khoản bị xoá. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Permission, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget};
use uuid::Uuid;

use super::*;
use crate::http::test_support::app_built;

const READ: Permission = ScopedPermission::new("probe.read", "Read notes.").permission();
const WRITE: Permission = ScopedPermission::new("probe.write", "Write notes.").permission();
const ITEMS: ShareKind =
    ShareKind::new("probe.item", WRITE, &[ShareRelation::new("viewer", &[READ])]);

/// Bản ghi thử ở nút gốc của khách.
struct Items;

#[autoxide_kernel::async_trait]
impl ShareTarget for Items {
    async fn target(&self, tenant: &TenantContext, _: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok(Some(OrgTarget::unowned(OrgId::from_uuid(tenant.id().as_uuid()))))
    }
}

/// Module thử: khai `probe.read` / `probe.write` và loại bản ghi chia sẻ được `probe.item`.
struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(ITEMS, Arc::new(Items))
    }
}

/// Gọi `/api/v1/kernel/shares…`; trả trạng thái và thân JSON.
async fn shares(
    app: &TestApp,
    method: &str,
    path: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request =
        app.request(method, &format!("/api/v1/kernel/shares{path}")).header("authorization", who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

#[tokio::test]
async fn ket_thuc_quyen_tam_som_rut_chia_se_lam_bang_no() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder.module(Probe)).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let admin = bearer_home(&app, "root@example.com", PASSWORD).await;
        let body = json!({"name": "sharer", "permissions": ["probe.read", "probe.write"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role_id = role["data"]["id"].as_str().unwrap().to_owned();
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let path = format!("/roles/{role_id}/activation");
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let members = format!("/users/{ada_id}/memberships");
        let memberships = |eligible: bool| {
            let roles = if eligible { json!([role_id]) } else { json!([]) };
            json!({"memberships": [{
                "org_id": tenant.id().as_uuid(), "role_ids": roles, "eligible_role_ids": roles,
            }]})
        };
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;

        // Ada kích hoạt role rồi chia bản ghi `item` cho người khác; trả id lần kích hoạt.
        let item = Uuid::now_v7();
        let listing = format!("?object_kind=probe.item&object_id={item}");
        let activate_and_share = async || {
            let (status, _, active) = call(
                &app,
                "POST",
                "/me/role-activations",
                Some(&ada),
                Some(activation(&role_id, &tenant, 30)),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{active}");
            let body = json!({
                "object_kind": "probe.item", "object_id": item, "subject_kind": "user",
                "subject_id": Uuid::now_v7(), "relation": "viewer",
            });
            let (status, shared) = shares(&app, "POST", "", &ada, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            let (_, listed) = shares(&app, "GET", &listing, &admin, None).await;
            assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");
            active["data"]["id"].as_str().unwrap().to_owned()
        };
        let live = async || {
            let (status, listed) = shares(&app, "GET", &listing, &admin, None).await;
            assert_eq!(status, StatusCode::OK, "{listed}");
            listed["data"].as_array().unwrap().len()
        };

        // Tự kết thúc sớm: chia sẻ bị rút ngay.
        let id = activate_and_share().await;
        let path = format!("/me/role-activations/{id}");
        let (status, _, ended) = call(&app, "DELETE", &path, Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK, "{ended}");
        assert_eq!(live().await, 0);

        // Gỡ membership đủ điều kiện: lần kích hoạt kết thúc, chia sẻ cũng vậy.
        activate_and_share().await;
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(false))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(live().await, 0);

        // Bỏ luật kích hoạt của role (kết thúc mọi lần kích hoạt của role, một lần rút cho mọi người): như vậy.
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        activate_and_share().await;
        let rule_path = format!("/roles/{role_id}/activation");
        let (status, _, removed) = call(&app, "DELETE", &rule_path, Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {removed}");
        assert_eq!(live().await, 0);
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let (status, _, saved) = call(&app, "PUT", &rule_path, Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");

        // Xoá role (kết thúc mọi lần kích hoạt của role, rồi xoá chia sẻ cho role): như vậy. Role thứ hai cùng permission.
        let body = json!({"name": "sharer2", "permissions": ["probe.read", "probe.write"]});
        let (status, _, second) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        let second_id = second["data"]["id"].as_str().unwrap().to_owned();
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let path = format!("/roles/{second_id}/activation");
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let both = json!({"memberships": [{
            "org_id": tenant.id().as_uuid(),
            "role_ids": [role_id, second_id],
            "eligible_role_ids": [role_id, second_id],
        }]});
        let (status, _, saved) = call(&app, "PUT", &members, Some(&admin), Some(both)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (status, _, active) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&second_id, &tenant, 30)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{active}");
        let body = json!({
            "object_kind": "probe.item", "object_id": item, "subject_kind": "user",
            "subject_id": Uuid::now_v7(), "relation": "viewer",
        });
        let (status, shared) = shares(&app, "POST", "", &ada, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        assert_eq!(live().await, 1);
        let (status, _, removed) =
            call(&app, "DELETE", &format!("/roles/{second_id}"), Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {removed}");
        assert_eq!(live().await, 0);

        // Xoá tài khoản.
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        activate_and_share().await;
        let (status, _, deleted) =
            call(&app, "DELETE", &format!("/users/{ada_id}"), Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {deleted}");
        assert_eq!(live().await, 0);
    })
    .await
    .unwrap();
}
