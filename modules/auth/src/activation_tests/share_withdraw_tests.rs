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
pub(super) struct Items;

#[autoxide_kernel::async_trait]
impl ShareTarget for Items {
    async fn target(&self, tenant: &TenantContext, _: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok(Some(OrgTarget::unowned(OrgId::from_uuid(tenant.id().as_uuid()))))
    }
}

/// Module thử: khai `probe.read` / `probe.write` và loại bản ghi chia sẻ được `probe.item`.
pub(super) struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(ITEMS, Arc::new(Items))
    }
}

/// Gọi `/api/v1/kernel/shares…`; trả trạng thái và thân JSON.
pub(super) async fn shares(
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
        let activate_and_share = async |who: &str| {
            let (status, _, active) = call(
                &app,
                "POST",
                "/me/role-activations",
                Some(who),
                Some(activation(&role_id, &tenant, 30)),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{active}");
            let body = json!({
                "object_kind": "probe.item", "object_id": item, "subject_kind": "user",
                "subject_id": Uuid::now_v7(), "relation": "viewer",
            });
            let (status, shared) = shares(&app, "POST", "", who, Some(body)).await;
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
        let id = activate_and_share(&ada).await;
        let path = format!("/me/role-activations/{id}");
        let (status, _, ended) = call(&app, "DELETE", &path, Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK, "{ended}");
        assert_eq!(live().await, 0);

        // Gỡ membership đủ điều kiện: lần kích hoạt kết thúc, chia sẻ cũng vậy.
        activate_and_share(&ada).await;
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(false))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(live().await, 0);

        // Bỏ luật kích hoạt của role (kết thúc mọi lần kích hoạt của role, một lần rút cho mọi người): như vậy.
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        activate_and_share(&ada).await;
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

        // Tắt tài khoản: lần kích hoạt kết thúc, chia sẻ làm bằng nó bị rút; bật lại không làm chúng sống lại.
        let id = activate_and_share(&ada).await;
        let user = format!("/users/{ada_id}");
        let (status, _, changed) =
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": true}))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(live().await, 0);
        let (status, _, changed) =
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": false}))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;
        let path = format!("/me/role-activations/{id}");
        let (_, _, seen) = call(&app, "GET", &path, Some(&ada), None).await;
        assert_eq!(seen["data"]["status"], "ended", "{seen}");
        assert_eq!(live().await, 0);

        // Tắt tài khoản cùng lúc người giữ tự kết thúc lần kích hoạt (Postgres: hai transaction chen nhau): không bên nào
        // lỗi nội bộ (thứ tự khoá người dùng → lần kích hoạt → khoá ghi chia sẻ ở cả hai), không còn chia sẻ.
        let id = activate_and_share(&ada).await;
        let own = format!("/me/role-activations/{id}");
        let ((disabled, _, _), (ended, _, _)) = tokio::join!(
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": true}))),
            call(&app, "DELETE", &own, Some(&ada), None),
        );
        assert_eq!(disabled, StatusCode::OK);
        assert!(!ended.is_server_error(), "{ended}");
        assert_eq!(live().await, 0);
        let (status, _, changed) =
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": false}))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;

        // Kích hoạt cùng lúc tắt tài khoản: dưới khoá dòng người dùng, kích hoạt chen sau lần tắt bị từ chối — không còn lần
        // kích hoạt nào sống để bật lại tài khoản làm sống lại.
        let body = activation(&role_id, &tenant, 30);
        let ((disabled, _, _), (activated, _, _)) = tokio::join!(
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": true}))),
            call(&app, "POST", "/me/role-activations", Some(&ada), Some(body)),
        );
        assert_eq!(disabled, StatusCode::OK);
        assert!(!activated.is_server_error(), "{activated}");
        let running = tenant
            .db()
            .read_latest()
            .find::<crate::role::activation::ActivationRow>()
            .filter(crate::role::activation::ActivationRow::USER_ID.eq(ada_id))
            .filter(crate::role::activation::ActivationRow::STATUS.eq("active".to_owned()))
            .count()
            .await
            .unwrap();
        assert_eq!(running, 0);
        let (status, _, changed) =
            call(&app, "PATCH", &user, Some(&admin), Some(json!({"disabled": false}))).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;

        // Khoá hết cửa vào (báo "không phải tôi", SCIM nhận tài khoản…): như tắt tài khoản.
        activate_and_share(&ada).await;
        let users = crate::user::UserService::new(
            crate::password::Passwords::new(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        )
        .with_shares(app.api::<autoxide_kernel::unstable::access::Shares>());
        let write = tenant.db().begin_write().await.unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        users.lock_out_in(&tenant, &write, actor, ada_id).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(live().await, 0);
        // Mật khẩu đã bị gỡ: đặt lại để đăng nhập tiếp phần sau.
        users.set_password(&tenant, actor, ada_id, PASSWORD.to_owned()).await.unwrap();
        let ada = bearer_home(&app, "ada@example.com", PASSWORD).await;

        // Xoá tài khoản.
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        activate_and_share(&ada).await;
        let (status, _, deleted) =
            call(&app, "DELETE", &format!("/users/{ada_id}"), Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {deleted}");
        assert_eq!(live().await, 0);
    })
    .await
    .unwrap();
}

/// Hệ thống danh tính cho nghỉ (SCIM `active: false`): lần kích hoạt kết thúc, chia sẻ làm bằng quyền tạm bị rút.
#[tokio::test]
async fn scim_cho_nghi_rut_chia_se_lam_bang_quyen_tam() {
    scim_cho_nghi(false).await;
}

/// Cùng một lệnh SCIM vừa đổi email vừa cho nghỉ: nhánh khoá mọi cửa vào chạy trước (và kết thúc quyền tạm), nhánh cho
/// nghỉ bỏ lần gọi thứ hai — kết quả vẫn là lần kích hoạt kết thúc, chia sẻ bị rút.
#[tokio::test]
async fn scim_doi_email_kem_cho_nghi_rut_chia_se_lam_bang_quyen_tam() {
    scim_cho_nghi(true).await;
}

async fn scim_cho_nghi(change_email: bool) {
    use autoxide_kernel::unstable::db::SqlQueries as _;

    use crate::scim::tests::{scim, scim_token, user_body};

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
        let token = scim_token(&app, &admin, None).await;
        let (status, created) =
            scim(&app, "POST", "/Users", &token, Some(user_body("grace@example.com", "g-1"))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let grace: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        services
            .users
            .set_initial_password(
                &tenant,
                autoxide_kernel::event::Actor::system(),
                grace,
                PASSWORD.to_owned(),
            )
            .await
            .unwrap();
        let body = json!({"name": "sharer", "permissions": ["probe.read", "probe.write"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role_id = role["data"]["id"].as_str().unwrap().to_owned();
        let rule = json!({"max_minutes": 60, "requires_approval": false});
        let path = format!("/roles/{role_id}/activation");
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let memberships = json!({"memberships": [{
            "org_id": tenant.id().as_uuid(), "role_ids": [role_id], "eligible_role_ids": [role_id],
        }]});
        let members = format!("/users/{grace}/memberships");
        let (status, _, saved) = call(&app, "PUT", &members, Some(&admin), Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let session = bearer_home(&app, "grace@example.com", PASSWORD).await;
        let (status, _, active) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&session),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{active}");
        let item = Uuid::now_v7();
        let body = json!({
            "object_kind": "probe.item", "object_id": item, "subject_kind": "user",
            "subject_id": Uuid::now_v7(), "relation": "viewer",
        });
        let (status, shared) = shares(&app, "POST", "", &session, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let listing = format!("?object_kind=probe.item&object_id={item}");
        let (_, listed) = shares(&app, "GET", &listing, &admin, None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");

        let (status, body) = if change_email {
            let mut replaced = user_body("grace.hopper@example.com", "g-1");
            replaced["active"] = json!(false);
            scim(&app, "PUT", &format!("/Users/{grace}"), &token, Some(replaced)).await
        } else {
            let deactivate = json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": "replace", "value": {"active": false}}],
            });
            scim(&app, "PATCH", &format!("/Users/{grace}"), &token, Some(deactivate)).await
        };
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["active"], false, "{body}");
        if change_email {
            // Email đổi thật: nhánh khoá mọi cửa vào đã chạy (không lặng lẽ thành nhánh chỉ cho nghỉ).
            assert_eq!(body["userName"], "grace.hopper@example.com", "{body}");
        }
        let (_, listed) = shares(&app, "GET", &listing, &admin, None).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        let (status, _, mine) = call(&app, "GET", "/role-activations", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{mine}");
        let rows = mine["data"].as_array().unwrap();
        assert!(!rows.is_empty(), "{mine}");
        assert!(rows.iter().all(|row| row["status"] != "active"), "{mine}");
        // Kết thúc đúng một lần (nhánh cho nghỉ không gọi lại sau nhánh khoá mọi cửa vào): một event kết thúc.
        let ended: Vec<(String,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.role_activation_ended'")
            .all()
            .await
            .unwrap();
        assert_eq!(ended.len(), 1, "{ended:?}");
        // Một event thu hồi quyền lâu dài, kể cả khi cùng lệnh vừa đổi email vừa cho nghỉ.
        let revoked: Vec<(String,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.access_revoked'")
            .all()
            .await
            .unwrap();
        assert_eq!(revoked.len(), 1, "{revoked:?}");
        let reason = serde_json::from_str::<Value>(&revoked[0].0).unwrap()["after"]["reason"].clone();
        assert_eq!(reason, if change_email { "locked_out" } else { "disabled" });
    })
    .await
    .unwrap();
}

/// Kích hoạt kiểm dưới khoá dòng người dùng rằng tài khoản chưa bị tắt: quyền dựng trước lúc tắt (request chen ngay
/// sau lần tắt) không tạo được lần kích hoạt nào — đối chứng: chưa tắt thì kích hoạt được. Tất định (không đua).
#[tokio::test]
async fn kich_hoat_sau_khi_tai_khoan_bi_tat_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app(test).await;
        let tenant = services.tenant.clone();
        let (_, _, role_id) = eligible_ada(&app, &services, false).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let input = || crate::role::activation::ActivationInput {
            role_id: role_id.parse().unwrap(),
            org_id: tenant.id().as_uuid(),
            reason: "Check who signed up this week".to_owned(),
            minutes: 30,
        };
        // Quyền của ada dựng TRƯỚC lúc tắt (như request đã qua bước xác thực).
        let principal = autoxide_kernel::access::Principal::new(ada_id, Vec::<String>::new());
        crate::user::entity_for_tests::disable(&tenant, ada_id).await;
        let refused = services.roles.activate(&tenant, &principal, input()).await.unwrap_err();
        assert_eq!(refused.code(), "auth.user_disabled");
        let running = tenant
            .db()
            .read_latest()
            .find::<crate::role::activation::ActivationRow>()
            .filter(crate::role::activation::ActivationRow::USER_ID.eq(ada_id))
            .count()
            .await
            .unwrap();
        assert_eq!(running, 0);
        // Đối chứng: bật lại thì kích hoạt được.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<crate::user::entity::UserRow>()
            .set(
                crate::user::entity::UserRow::DISABLED_AT,
                None::<autoxide_kernel::time::Timestamp>,
            )
            .filter(crate::user::entity::UserRow::ID.eq(ada_id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        services.roles.activate(&tenant, &principal, input()).await.unwrap();
    })
    .await
    .unwrap();
}
