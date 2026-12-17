//! `ShareKind::guarded_by`: chia sẻ bản ghi KHÔNG phải của mình (hay chọn nó cho API key "chỉ bản ghi đã chọn") đòi thêm
//! permission của loại; chủ luôn chia được; loại không khai guard chạy như cũ. Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, OnceLock};

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget, Shares};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("probe.read", "Read probes.").permission();
const WRITE: Permission = ScopedPermission::new("probe.write", "Edit probes.").permission();
const PERSONAL: Permission = Permission::new("probe.read_personal", "See probes unmasked.");
const RELATIONS: &[ShareRelation] = &[ShareRelation::new("viewer", &[READ])];
/// Loại có guard và loại không có guard, cùng một bản ghi.
const GUARDED: ShareKind = ShareKind::new("probe.guarded", WRITE, RELATIONS).guarded_by(PERSONAL);
const PLAIN: ShareKind = ShareKind::new("probe.plain", WRITE, RELATIONS);
const ITEM: Uuid = Uuid::from_u128(0x1);
const NODE: OrgId = OrgId::from_uuid(Uuid::from_u128(0xA1));
const OWNER: Uuid = Uuid::from_u128(7);

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok((id == ITEM).then(|| OrgTarget::owned(NODE, Some(OWNER))))
    }
}

/// Giữ `Shares` để test gọi `prepare_for_key` (đường chọn bản ghi cho API key).
static SHARES: OnceLock<Shares> = OnceLock::new();

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE, PERSONAL])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let _ = SHARES.set(context.require::<Shares>()?.as_ref().clone());
        context.shareable(GUARDED, Arc::new(Items))?;
        context.shareable(PLAIN, Arc::new(Items))
    }
}

fn person(user: Uuid, org: OrgId, personal: bool) -> Principal {
    let mut grants = vec![
        ("probe.read".to_owned(), Grant::new(org, Scope::Subtree)),
        ("probe.write".to_owned(), Grant::new(org, Scope::Subtree)),
    ];
    if personal {
        grants.push(("probe.read_personal".to_owned(), Grant::new(org, Scope::Tenant)));
    }
    Principal::with_grants(user, grants)
}

fn share(kind: &str) -> serde_json::Value {
    json!({
        "object_kind": kind, "object_id": ITEM,
        "subject_kind": "user", "subject_id": Uuid::now_v7(), "relation": "viewer",
    })
}

#[tokio::test]
async fn chia_se_va_chon_cho_key_dung_guard() {
    TestDatabase::run(async |test| {
        let a = OrgId::from_uuid(Uuid::now_v7());
        let app = TestApp::builder(test)
            .principal("owner", person(OWNER, a, false))
            .principal("scope", person(Uuid::from_u128(8), a, false))
            .principal("guarded", person(Uuid::from_u128(9), a, true))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, a, 8).await.unwrap();
        write.commit().await.unwrap();

        let grant = async |who: &str, kind: &str| {
            let answer = app
                .post("/api/v1/kernel/shares")
                .token(who)
                .json(share(kind))
                .unchecked()
                .send()
                .await
                .unwrap();
            (answer.status_code(), answer.json())
        };
        // Chủ: luôn chia được, kể cả không có permission của guard.
        assert_eq!(grant("owner", "probe.guarded").await.0, StatusCode::CREATED);
        // Không phải chủ, thiếu permission của guard: từ chối với code riêng; loại không khai guard thì như cũ.
        let (status, refused) = grant("scope", "probe.guarded").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "kernel.share_guard_missing");
        assert_eq!(grant("scope", "probe.plain").await.0, StatusCode::CREATED);
        // Không phải chủ nhưng có permission của guard: chia được.
        assert_eq!(grant("guarded", "probe.guarded").await.0, StatusCode::CREATED);

        // API key "chỉ bản ghi đã chọn": cùng luật.
        let shares = SHARES.get().unwrap();
        let tenant = app.default_tenant();
        let record = |kind: &str| vec![(kind.to_owned(), ITEM, "viewer".to_owned())];
        let choose = async |who: &str, kind: &str| {
            let principal = match who {
                "owner" => person(OWNER, a, false),
                "scope" => person(Uuid::from_u128(8), a, false),
                _ => person(Uuid::from_u128(9), a, true),
            };
            shares.prepare_for_key(&tenant, &principal, &record(kind)).await
        };
        assert!(choose("owner", "probe.guarded").await.is_ok());
        assert!(choose("guarded", "probe.guarded").await.is_ok());
        let refused = choose("scope", "probe.guarded").await.unwrap_err();
        assert_eq!(refused.code(), "validation_failed", "{refused:?}");
        assert!(choose("scope", "probe.plain").await.is_ok());
    })
    .await
    .unwrap();
}

/// Guard mang permission chưa khai: khởi động lỗi, không im lặng chặn mọi người không phải chủ.
#[tokio::test]
async fn guard_chua_khai_thi_khoi_dong_loi() {
    const TYPO: ShareKind = ShareKind::new("typo.item", WRITE, RELATIONS)
        .guarded_by(Permission::new("typo.read_personl", "Typo."));
    struct Typo;
    impl Module for Typo {
        fn manifest(&self) -> Manifest {
            Manifest::new("typo", "").permissions([READ, WRITE])
        }
        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.shareable(TYPO, Arc::new(Items))
        }
    }
    TestDatabase::run(async |test| {
        let built = TestApp::builder(test).module(Typo).build().await;
        assert!(built.is_err(), "a guard that no module declares must fail the start");
    })
    .await
    .unwrap();
}
