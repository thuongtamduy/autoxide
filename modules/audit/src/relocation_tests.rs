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
use autoxide_kernel::unstable::tenancy::{
    RelocationInput, RelocationKind, TenantRelocation, TenantRelocations,
};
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

/// Chạy lượt `input` mà bảng audit lỗi giả lần lượt theo `failures`: mỗi `(khách, n)` là lỗi sau `n` lô đã ghi vào
/// chuỗi của khách nhận (bước chép) hay đã xoá ở khách nguồn (bước dọn của lượt gộp) `khách`; mỗi lỗi dừng lượt giữa
/// chừng, chạy lại thì đi tiếp, lần cuối xong. Trả lượt đã xong.
async fn relocate_failing(
    app: &TestApp,
    input: &RelocationInput,
    failures: &[(Uuid, u32)],
) -> TenantRelocation {
    let service = app.api::<TenantRelocations>().unwrap();
    let started = service.start(Actor::system(), input, None, false).await.unwrap();
    for (tenant, batches) in failures {
        crate::relocation::tests::fail_after(*tenant, *batches);
        let failed = service.run(started.id, "test").await;
        assert!(failed.is_err(), "{failed:?}");
    }
    let done = service.run(started.id, "test").await.unwrap();
    assert_eq!(done.state, "done", "{done:?}");
    settle(app).await;
    done
}

/// Số dòng bảng `audit_entry` trong báo cáo của lượt đã xong.
fn audit_rows(done: &TenantRelocation) -> Option<u64> {
    done.tables.iter().find(|table| table.table == "audit_entry").map(|table| table.rows)
}

/// Chép audit theo lô, mỗi lô một transaction: lỗi giữa chừng (đã có lô ghi xong ở đích) rồi chạy lại thì khách nhận có
/// mỗi dòng đúng một lần, số thứ tự liền nhau, chuỗi mọi khách kiểm xanh — cả khi tách (khách mới) lẫn khi gộp (khách
/// có sẵn chuỗi).
#[tokio::test]
async fn chep_audit_theo_lo_loi_giua_chung_chay_lai_du_mot_ban() {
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
        let north = Uuid::now_v7();
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root, 8).await.unwrap();
        write.commit().await.unwrap();
        // Tám dòng về nhánh: ba lô (lô 3 dòng trong test).
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let mut branch = Vec::new();
        for index in 0..8 {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"org_id": north, "n": index}}),
            )
            .subject(Some(format!("branch.unit:{north}")))
            .occurred_at(Timestamp::now());
            branch.push(delivered.id);
            recorder.handle(&delivered).await.unwrap();
        }
        settle(&app).await;

        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        let done = relocate_failing(&app, &split, &[(north, 1)]).await;
        // Báo cáo của lượt chạy lại đếm cả lô đã ghi ở lần trước: đủ tám dòng.
        assert_eq!(audit_rows(&done), Some(8), "{:?}", done.tables);
        let moved = tenant(&app, "a-north").await;
        let spare = moved.database().clone();
        let at_target = rows(&spare, north).await;
        for id in &branch {
            assert_eq!(at_target.iter().filter(|row| row.id == *id).count(), 1, "{id}");
        }
        let mut sequences: Vec<i64> = at_target.iter().filter_map(|row| row.sequence).collect();
        sequences.sort_unstable();
        assert_eq!(sequences, (1..=sequences.len() as i64).collect::<Vec<_>>());
        chain_intact(&app).await;

        // Gộp ngược lại, lỗi sau một lô: khách `a` đã có các dòng (bản ghi lại khi tách là cùng lịch sử) — chạy lại vẫn
        // đúng một bản mỗi dòng, kể cả dòng khách mới ghi sau khi tách.
        let later = Delivered::new(
            moved.clone(),
            "branch",
            "branch.note_added",
            json!({"after": {"org_id": north, "n": "later"}}),
        )
        .subject(Some(format!("branch.unit:{north}")))
        .occurred_at(Timestamp::now());
        recorder.handle(&later).await.unwrap();
        settle(&app).await;
        let source_rows = rows(&spare, north).await;
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch comes back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root.as_uuid()));
        // Lỗi lần đầu ở bước chép (sau một lô ghi vào `a`), lần hai ở bước dọn nguồn (sau một lô đã xoá ở `a-north`):
        // dọn theo lô chạy lại xoá nốt phần còn lại.
        let done = relocate_failing(&app, &merge, &[(a.id().as_uuid(), 1), (north, 1)]).await;
        assert_eq!(audit_rows(&done), Some(source_rows.len() as u64), "{:?}", done.tables);
        let back = rows(&main, a.id().as_uuid()).await;
        for row in &source_rows {
            assert_eq!(back.iter().filter(|kept| kept.id == row.id).count(), 1, "{}", row.id);
        }
        let mut sequences: Vec<i64> = back.iter().filter_map(|row| row.sequence).collect();
        sequences.sort_unstable();
        assert_eq!(sequences, (1..=sequences.len() as i64).collect::<Vec<_>>());
        assert!(rows(&spare, north).await.is_empty());
        chain_intact(&app).await;
    })
    .await
    .unwrap();
}

/// Chuỗi audit của khách nguồn bị sửa: lượt gộp dừng ở bước kiểm của bảng audit, TRƯỚC khi kernel ghi gì vào khách nhận
/// (không có khách nhận nửa chừng); khách nhận không có nút hay dòng audit nào của khách bị gộp.
#[tokio::test]
async fn gop_khi_chuoi_nguon_bi_sua_dung_truoc_khi_ghi() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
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
        let north = Uuid::now_v7();
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root, 8).await.unwrap();
        write.commit().await.unwrap();
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let delivered = Delivered::new(
            a.clone(),
            "branch",
            "branch.note_added",
            json!({"after": {"org_id": north}}),
        )
        .subject(Some(format!("branch.unit:{north}")))
        .occurred_at(Timestamp::now());
        recorder.handle(&delivered).await.unwrap();
        settle(&app).await;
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
        let spare = tenant(&app, "a-north").await.database().clone();
        // Sửa mã băm một dòng của chuỗi khách mới.
        let write = all_tenants(&spare).begin_write().await.unwrap();
        // tenant-scope: test sửa một dòng audit của khách nêu rõ.
        write
            .update::<AuditEntry>()
            .set(AuditEntry::CHAIN_HASH, Some("00".to_owned()))
            .filter(AuditEntry::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(north))))
            .filter(AuditEntry::ID.eq(delivered.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let before = rows(&main, a.id().as_uuid()).await.len();
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch comes back.".to_owned(),
        )
        .into(Some("a".to_owned()))
        .under_org(Some(root.as_uuid()));
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        // Chạy lại không bao giờ qua: lượt kết thúc với lý do, hai khách phục vụ lại.
        let failed = service.run(started.id, "test").await.unwrap();
        assert_eq!(failed.state, "failed", "{failed:?}");
        assert!(failed.error.clone().unwrap_or_default().contains("tampered"), "{failed:?}");
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }
        assert_eq!(rows(&main, a.id().as_uuid()).await.len(), before);
        // tenant-scope: test đếm nút của khách nhận nêu rõ ở câu.
        let units: Vec<(i64,)> = all_tenants(&main)
            .read_latest()
            .sql("SELECT COUNT(id) FROM kernel_org_units WHERE tenant_id = :owner AND id = :unit")
            .bind("owner", a.id().as_uuid())
            .bind("unit", north)
            .all()
            .await
            .unwrap();
        assert_eq!(units[0].0, 0, "khách nhận không mang nút của khách bị gộp");
    })
    .await
    .unwrap();
}

/// Tách nhánh của `a` sang database `spare` (dòng audit về nhánh ghi lại với cùng `id`, bản gốc ở lại `a`), rồi gộp khách
/// mới vào khách `b` cùng database với `a`: khoá chính (`tenant_id`, `id`) nên `b` nhận bản của mình dù `a` có cùng `id` —
/// không bỏ qua im lặng rồi xoá bản ở nguồn; chuỗi mọi khách kiểm xanh.
#[tokio::test]
async fn gop_vao_khach_thu_ba_cung_database_giu_du_audit() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .tenant("b")
            .placement("spare")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let (a, b) = (tenant(&app, "a").await, tenant(&app, "b").await);
        let main = a.database().clone();
        let north = Uuid::now_v7();
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        let _ = OrgTree::insert_root(&write, b.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root_of(a.id()), 8).await.unwrap();
        write.commit().await.unwrap();
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let delivered =
            Delivered::new(a.clone(), "branch", "branch.note_added", json!({"after": {"n": 1}}))
                .subject(Some(format!("branch.unit:{north}")))
                .occurred_at(Timestamp::now());
        recorder.handle(&delivered).await.unwrap();
        settle(&app).await;
        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        relocate(&app, &split).await;

        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch joins b.".to_owned(),
        )
        .into(Some("b".to_owned()))
        .under_org(Some(root_of(b.id()).as_uuid()));
        relocate(&app, &merge).await;
        let at_b = rows(&main, b.id().as_uuid()).await;
        assert_eq!(at_b.iter().filter(|row| row.id == delivered.id).count(), 1);
        let at_a = rows(&main, a.id().as_uuid()).await;
        assert_eq!(at_a.iter().filter(|row| row.id == delivered.id).count(), 1);
        chain_intact(&app).await;
    })
    .await
    .unwrap();
}

/// Kế hoạch tách đếm theo nhóm `subject` (nhiều lô nhóm: lô 4 nhóm trong test) đúng bằng số dòng bước chép ghi lại:
/// mỗi `subject` nhiều dòng, ID ở cuối hay giữa chữ, `subject` không có UUID, một `subject` mang hai ID đi theo (tính
/// một lần), dòng về nút ở lại không tính.
#[tokio::test]
async fn ke_hoach_tach_dem_theo_nhom_subject_bang_so_dong_chep() {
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
        let (north, south) = (Uuid::now_v7(), Uuid::now_v7());
        let shops: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root, 8).await.unwrap();
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(south), root, 8).await.unwrap();
        for shop in &shops {
            OrgTree::insert(&write, a.id(), OrgId::from_uuid(*shop), OrgId::from_uuid(north), 8)
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let record = async |subject: String| {
            let delivered =
                Delivered::new(a.clone(), "branch", "branch.note_added", json!({"after": {}}))
                    .subject(Some(subject))
                    .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        };
        // Về nhánh: 3 dòng mỗi cửa hàng (5 nhóm), 2 dòng về `north` với ID giữa chữ, 1 dòng mang hai ID đi theo.
        let mut expected = 0;
        for shop in &shops {
            for _ in 0..3 {
                record(format!("branch.unit:{shop}")).await;
                expected += 1;
            }
        }
        for _ in 0..2 {
            record(format!("branch.pair:{north}:x")).await;
            expected += 1;
        }
        record(format!("branch.link:{north}:{}", shops[0])).await;
        expected += 1;
        // Không đi theo: nút ở lại, ID lạ, `subject` không có UUID.
        for subject in [
            format!("branch.unit:{south}"),
            format!("branch.unit:{}", Uuid::now_v7()),
            "kernel.setting:public_url".to_owned(),
        ] {
            for _ in 0..2 {
                record(subject.clone()).await;
            }
        }
        settle(&app).await;

        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = serde_json::to_value(service.plan(&split, Language::En).await.unwrap()).unwrap();
        let planned = plan["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|table| table["table"] == "audit_entry")
            .and_then(|table| table["rows"].as_u64());
        assert_eq!(planned, Some(expected), "{plan}");
        let done = relocate_failing(&app, &split, &[]).await;
        assert_eq!(audit_rows(&done), Some(expected), "{:?}", done.tables);
    })
    .await
    .unwrap();
}

/// Bằng chứng riêng dòng của khách (theo id) trên `database`.
async fn entry_proofs_of(database: &Database, tenant: TenantId) -> Vec<String> {
    // tenant-scope: test đọc bằng chứng của một khách nêu rõ ở câu.
    all_tenants(database)
        .read_latest()
        .find::<crate::entity::ForgottenSubject>()
        .filter(crate::entity::ForgottenSubject::TENANT_ID.eq(TenantKey::new(tenant)))
        .select((crate::entity::ForgottenSubject::SUBJECT,))
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|(subject,)| subject)
        .collect()
}

/// Dòng bỏ dữ liệu theo bằng chứng riêng dòng (bản nâng cấp `u0003_unkeyed_hashes`, chạy trên database có hai khách,
/// mỗi khách một dòng cũ: bằng chứng ký bằng khoá của đúng khách đó) đi theo lượt tách rồi lượt gộp sang khách thứ ba:
/// khách nhận giữ bằng chứng của dòng (không phải của `subject`: nhớ subject là coi cả đối tượng như đã xoá), chuỗi
/// của mọi khách kiểm xanh.
#[tokio::test]
async fn tach_gop_chep_bang_chung_bo_du_lieu_rieng_dong() {
    use autoxide_kernel::migration::DataUpgrade as _;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .tenant("b")
            .placement("spare")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let (a, b) = (tenant(&app, "a").await, tenant(&app, "b").await);
        let main = a.database().clone();
        let north = Uuid::now_v7();
        let write = all_tenants(&main).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        let _ = OrgTree::insert_root(&write, b.id()).await;
        OrgTree::insert(&write, a.id(), OrgId::from_uuid(north), root_of(a.id()), 8).await.unwrap();
        write.commit().await.unwrap();
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        // Như bản cũ đã ghi: số điện thoại băm không khoá. Dòng đi theo lượt tách khi `subject` mang ID của nhánh.
        let legacy = |tenant: &TenantContext, subject: String| {
            Delivered::new(
                tenant.clone(),
                "auth",
                "auth.phone_verified",
                json!({"after": {"phone": format!("sha256:{}", autoxide_kernel::secret::sha256("+84901234567"))}}),
            )
            .subject(Some(subject))
            .occurred_at(Timestamp::now())
        };
        let moving = legacy(&a, format!("branch.unit:{north}"));
        let at_b = legacy(&b, format!("auth.user:{}", Uuid::now_v7()));
        recorder.handle(&moving).await.unwrap();
        recorder.handle(&at_b).await.unwrap();
        settle(&app).await;
        let context = autoxide_kernel::migration::UpgradeContext::new(
            main.clone(),
            autoxide_kernel::secret::SecretKey::new(main.clone(), None),
        )
        .declared_by(&crate::chain::tests::manifest());
        crate::migration::u0003_unkeyed_hashes::UnkeyedHashes.up(&context).await.unwrap();
        assert_eq!(entry_proofs_of(&main, a.id()).await, [crate::forgotten::entry_proof(moving.id)]);
        assert_eq!(entry_proofs_of(&main, b.id()).await, [crate::forgotten::entry_proof(at_b.id)]);
        chain_intact(&app).await;

        let split = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        relocate(&app, &split).await;
        let moved = tenant(&app, "a-north").await;
        let copied = rows(moved.database(), moved.id().as_uuid()).await;
        let row = copied.iter().find(|row| row.id == moving.id).unwrap();
        assert_eq!((&row.before, &row.after, &row.details), (&None, &None, &None));
        assert_eq!(
            entry_proofs_of(moved.database(), moved.id()).await,
            [crate::forgotten::entry_proof(moving.id)]
        );
        chain_intact(&app).await;

        let merge = RelocationInput::new(
            RelocationKind::Merge,
            "a-north".to_owned(),
            "The north branch joins b.".to_owned(),
        )
        .into(Some("b".to_owned()))
        .under_org(Some(root_of(b.id()).as_uuid()));
        relocate(&app, &merge).await;
        let mut at_b_proofs = entry_proofs_of(&main, b.id()).await;
        at_b_proofs.sort();
        let mut expected =
            vec![crate::forgotten::entry_proof(moving.id), crate::forgotten::entry_proof(at_b.id)];
        expected.sort();
        assert_eq!(at_b_proofs, expected);
        chain_intact(&app).await;
    })
    .await
    .unwrap();
}
