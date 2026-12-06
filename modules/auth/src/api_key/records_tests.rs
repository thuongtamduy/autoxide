//! API key "chỉ bản ghi đã chọn" (bước 54 P4): chọn bản ghi khi tạo key, key chỉ với tới bản ghi đó (trong phạm vi
//! của chủ key), không chọn được bản ghi mình không chia được, xoay vòng giữ bản ghi, xoá key xoá chia sẻ. Loại bản
//! ghi chia sẻ được là của một module giả `probe`. Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::Decision;
use autoxide_kernel::access::{OrgTarget, Permission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget, Shares};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, bearer, call};
use crate::user::NewUser;

const PROBE_READ: Permission = Permission::new("probe.read", "Read notes.");
const PROBE_WRITE: Permission = Permission::new("probe.write", "Write notes.");
const PROBES: ShareKind = ShareKind::new(
    "probe.item",
    PROBE_WRITE,
    &[
        ShareRelation::new("viewer", &[PROBE_READ]),
        ShareRelation::new("editor", &[PROBE_READ, PROBE_WRITE]),
    ],
);
const CHOSEN: Uuid = Uuid::from_u128(0xC1);
const OTHER: Uuid = Uuid::from_u128(0xC2);

/// Module giả: hai bản ghi `probe.item` ở nút gốc.
struct Probe;

struct Items;

#[autoxide_kernel::async_trait]
impl ShareTarget for Items {
    async fn target(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok([CHOSEN, OTHER].contains(&id).then(|| OrgTarget::new(root_of(tenant.id()), None)))
    }
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_READ, PROBE_WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(PROBES, Arc::new(Items))
    }
}

fn target(tenant: &TenantContext) -> OrgTarget {
    OrgTarget::new(root_of(tenant.id()), None)
}

#[tokio::test]
async fn key_chi_ban_ghi_da_chon() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder.module(Probe)).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;

        // Bản ghi không có, loại không chia sẻ được, quan hệ lạ: báo một lần, theo vị trí.
        let body = json!({
            "name": "bad", "current_password": PASSWORD, "permissions": ["probe.read"],
            "records": [
                {"kind": "probe.item", "id": Uuid::now_v7(), "relation": "viewer"},
                {"kind": "nothing.here", "id": CHOSEN, "relation": "viewer"},
                {"kind": "probe.item", "id": CHOSEN, "relation": "owner"},
            ],
        });
        let (status, _, refused) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let fields: Vec<&str> =
            refused["errors"].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap()).collect();
        assert_eq!(fields, ["records[0]", "records[1]", "records[2]"], "{refused}");

        let body = json!({
            "name": "one record", "current_password": PASSWORD, "permissions": ["probe.read", "probe.write"],
            "records": [{"kind": "probe.item", "id": CHOSEN, "relation": "viewer"}],
        });
        let (status, _, created) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["records_only"], true);
        let id: Uuid = created["data"]["id"].as_str().unwrap().parse().unwrap();
        let secret = created["data"]["key"].as_str().unwrap().to_owned();
        let shares = app.api::<Shares>().unwrap();
        assert_eq!(
            shares.of_key(&tenant, id).await.unwrap(),
            [("probe.item".to_owned(), CHOSEN, "viewer".to_owned())]
        );

        let facts = crate::role::conditions::RequestFacts::new(None);
        // Service của test dựng riêng, nối với dịch vụ chia sẻ của app (key rào cần nó; thiếu thì từ chối key).
        let api_keys = crate::api_key::ApiKeyService::new(
            services.roles.clone(),
            services.sessions.clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            services.mfa.clone(),
            services.passkeys.clone(),
        );
        let refused = api_keys.authenticate(&tenant, &secret, &facts).await.unwrap_err();
        assert_eq!(refused.code(), "internal_error", "no share service: the key is refused, never unfenced");
        let api_keys = api_keys.with_shares(shares.clone());
        let key = api_keys.authenticate(&tenant, &secret, &facts).await.unwrap();
        assert!(key.has_record_fence());
        let read = tenant.db().read();
        let decide = async |permission: &Permission, id: Uuid| {
            key.check_on(&read, permission, &PROBES, id, target(&tenant)).await.unwrap()
        };
        assert_eq!(decide(&PROBE_READ, CHOSEN).await, Decision::Allow);
        assert_eq!(decide(&PROBE_READ, OTHER).await, Decision::OutOfScope, "not chosen");
        assert_eq!(decide(&PROBE_WRITE, CHOSEN).await, Decision::OutOfScope, "`viewer` does not write");
        // Chủ key không bị rào theo bản ghi.
        let owner = services.roles.principal(&tenant, key.user_id()).await.unwrap();
        assert!(!owner.has_record_fence());
        assert_eq!(owner.check_on(&read, &PROBE_READ, &PROBES, OTHER, target(&tenant)).await.unwrap(), Decision::Allow);

        // Xoay vòng: key mới giữ đúng các bản ghi.
        let body = json!({"current_password": PASSWORD, "overlap_hours": 0});
        let (status, _, rotated) =
            call(&app, "POST", &format!("/api-keys/{id}/rotate"), Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{rotated}");
        let new_id: Uuid = rotated["data"]["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(rotated["data"]["records_only"], true);
        assert_eq!(
            shares.of_key(&tenant, new_id).await.unwrap(),
            [("probe.item".to_owned(), CHOSEN, "viewer".to_owned())]
        );

        // Thu hồi key: chia sẻ của nó đi cùng.
        let (status, _, _) = call(&app, "DELETE", &format!("/api-keys/{new_id}"), Some(&session), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(shares.of_key(&tenant, new_id).await.unwrap().is_empty());

        // Key không chọn bản ghi: không rào.
        let body = json!({"name": "plain", "current_password": PASSWORD, "permissions": ["probe.read"]});
        let (status, _, created) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["records_only"], false);
        let plain = api_keys
            .authenticate(&tenant, created["data"]["key"].as_str().unwrap(), &facts)
            .await
            .unwrap();
        assert!(!plain.has_record_fence());
    })
    .await
    .unwrap();
}
