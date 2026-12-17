//! Test audit log khi tách / gộp khách: tách nhánh `north` của khách `a` thành khách riêng ở database khác — dòng về
//! nhánh được ghi lại vào chuỗi của khách mới (đúng khách, không lẫn dòng của nhánh ở lại), nguồn giữ nguyên; gộp ngược
//! lại — khách nhận có mỗi dòng đúng một lần, khách đã gộp không còn dòng audit nào; chuỗi của mọi khách kiểm xanh.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead};

async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(2).unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        let ran = worker.run_once().await.unwrap();
        if delivered == 0 && ran == 0 {
            return;
        }
    }
}

async fn tenant(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

/// Mọi dòng audit của khách `tenant` trên `database`.
async fn rows(database: &Database, tenant: Uuid) -> Vec<AuditEntry> {
    // tenant-scope: test đọc dòng của một khách nêu rõ ở câu, trên database nêu rõ.
    all_tenants(database)
        .read()
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(tenant))))
        .all()
        .await
        .unwrap()
}

/// Mọi dòng audit trên `database`, của mọi khách.
async fn every_row(database: &Database) -> Vec<AuditEntry> {
    // tenant-scope: test kiểm không dòng nào nằm sai khách.
    all_tenants(database).read().find::<AuditEntry>().all().await.unwrap()
}

async fn heads(database: &Database, tenant: Uuid) -> usize {
    // tenant-scope: như trên.
    all_tenants(database)
        .read()
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(tenant))))
        .all()
        .await
        .unwrap()
        .len()
}

async fn chain_intact(app: &TestApp) {
    for (module, check) in app.modules().checks() {
        if module == "audit" && check.name == "chain" {
            let finding = check.run().await;
            assert_eq!(finding.status, Status::Ok, "{}", finding.message);
        }
    }
}

async fn relocate(app: &TestApp, input: &RelocationInput) {
    let service = app.api::<TenantRelocations>().unwrap();
    let plan = serde_json::to_value(service.plan(input, Language::En).await.unwrap()).unwrap();
    assert_eq!(plan["ready"], json!(true), "{plan}");
    let started = service.start(Actor::system(), input, None, false).await.unwrap();
    let done = service.run(started.id, "test").await.unwrap();
    assert_eq!(done.state, "done", "{done:?}");
    settle(app).await;
}

#[tokio::test]
async fn tach_gop_khach_audit_dung_khach_khong_lan() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .placement("spare")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        let root = root_of(a.id());
        let (north, shop, south) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root, 8).await.unwrap();
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(shop), OrgId::from_uuid(north), 8)
            .await
            .unwrap();
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(south), root, 8).await.unwrap();
        write.commit().await.unwrap();

        // Dòng về hai nút trong nhánh `north` và một nút ở lại.
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let mut ids = std::collections::HashMap::new();
        for (unit, name) in [(north, "north"), (shop, "shop"), (south, "south")] {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"org_id": unit, "name": name}}),
            )
            .actor(Actor::user(Uuid::now_v7()))
            .subject(Some(format!("branch.unit:{unit}")))
            .occurred_at(Timestamp::now())
            // Nguồn request ký bằng khoá của khách nguồn; chép sang khách nhận thì ký lại bằng khoá khách nhận.
            .origin(Some(autoxide_kernel::event::RequestOrigin::new(
                format!("req-{name}"),
                Some("192.0.2.10".parse().unwrap()),
                Some(40000),
            )));
            ids.insert(name, delivered.id);
            recorder.handle(&delivered).await.unwrap();
        }
        // Thêm dòng về nút ở lại, hơn một lô đọc (lô 3 dòng trong test): bước chép đi qua nhiều lô, có lô không dòng nào
        // đi theo, mà vẫn đủ dòng của nhánh.
        for _ in 0..4 {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"org_id": south, "name": "south"}}),
            )
            .subject(Some(format!("branch.unit:{south}")))
            .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        }
        settle(&app).await;
        let source_before: Vec<Uuid> =
            rows(&main, a.id().as_uuid()).await.into_iter().map(|row| row.id).collect();

        relocate(
            &app,
            &RelocationInput::new(
                RelocationKind::Split,
                "a".to_owned(),
                "The north branch becomes its own company.".to_owned(),
            )
            .org_id(Some(north))
            .slug(Some("a-north".to_owned()))
            .name(Some("A North".to_owned()))
            .placement(Some("spare".to_owned()))
            .keep_parent(false),
        )
        .await;
        let moved = tenant(&app, "a-north").await;
        assert_eq!(moved.id().as_uuid(), north);
        let spare = moved.database().clone();
        // Khách mới: đúng dòng về nhánh (hai nút), không có dòng của nút ở lại; mọi dòng trên database mới mang khách mới.
        let at_target: Vec<AuditEntry> = rows(&spare, north).await;
        for name in ["north", "shop"] {
            assert!(at_target.iter().any(|row| row.id == ids[name]), "{name} sang khách mới");
        }
        assert!(at_target.iter().all(|row| row.id != ids["south"]), "dòng của nút ở lại lọt sang");
        assert!(at_target.iter().all(|row| row.tenant_id == TenantKey::new(moved.id())));
        assert!(
            at_target.iter().filter(|row| row.id == ids["north"]).all(|row| row
                .client_ip
                .as_deref()
                == Some("192.0.2.10")
                && row.origin_mac.is_some())
        );
        let strays: Vec<AuditEntry> = every_row(&spare)
            .await
            .into_iter()
            .filter(|row| row.tenant_id != TenantKey::new(moved.id()))
            .collect();
        assert!(strays.is_empty(), "{strays:?}");
        // Nguồn giữ nguyên mọi dòng cũ (chuỗi nguồn không gãy).
        let at_source: Vec<Uuid> =
            rows(&main, a.id().as_uuid()).await.into_iter().map(|row| row.id).collect();
        assert!(source_before.iter().all(|id| at_source.contains(id)));
        chain_intact(&app).await;

        // Gộp ngược lại: khách nhận có mỗi dòng đúng một lần; khách đã gộp không còn dòng audit, đầu chuỗi nào.
        relocate(
            &app,
            &RelocationInput::new(
                RelocationKind::Merge,
                "a-north".to_owned(),
                "The north branch comes back.".to_owned(),
            )
            .into(Some("a".to_owned()))
            .under_org(Some(root.as_uuid())),
        )
        .await;
        let back = rows(&main, a.id().as_uuid()).await;
        for name in ["north", "shop", "south"] {
            assert_eq!(back.iter().filter(|row| row.id == ids[name]).count(), 1, "{name}");
        }
        assert!(back.iter().all(|row| row.tenant_id == TenantKey::new(a.id())));
        assert!(rows(&spare, north).await.is_empty(), "khách đã gộp còn dòng audit");
        assert_eq!(heads(&spare, north).await, 0);
        let strays: Vec<AuditEntry> = every_row(&spare).await;
        assert!(strays.is_empty(), "{strays:?}");
        chain_intact(&app).await;
        // Event tới muộn ở khách đã gộp (chuỗi đã dọn): bộ ghi bỏ qua, không lỗi lặp lại, không dựng lại dòng nào.
        let merged = tenant(&app, "a-north").await;
        let late =
            Delivered::new(merged, "kernel", "kernel.relocation_started", json!({"kind": "merge"}))
                .occurred_at(Timestamp::now());
        recorder.handle(&late).await.unwrap();
        assert!(rows(&spare, north).await.is_empty());
        assert_eq!(heads(&spare, north).await, 0);
    })
    .await
    .unwrap();
}
