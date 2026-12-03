//! Chế độ "nghỉ" (bước 70 P9) khi tách / gộp / dời khách: bảng của module tắt chỉ có ở một đầu, hay ở hai đầu với
//! phiên bản migration khác nhau. Kế hoạch (dry run) không đổi schema và đếm cả dòng của module tắt chỉ có ở nguồn;
//! lượt chạy thật đưa hai đầu về cùng migration rồi chép. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Module, Modules};
use autoxide_kernel::tenancy::{
    OrgId, OrgTree, RelocationInput, RelocationKind, TenantRelocations,
};
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use super::dormant::{Legacy, LegacyV2, add_note, count, install_legacy, placement};

/// App có `legacy` (bản `module`) nhưng tắt, khách `a`, placement `spare`.
async fn app_with(test: &TestDatabase, module: impl Module + 'static) -> TestApp {
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
        .module_turned_off(module)
        .tenant("a")
        .placement("spare")
        .build()
        .await
        .unwrap();
    app.skip_relocation_wait().unwrap();
    app
}

async fn has_legacy(database: &Database) -> bool {
    autoxide_testkit::schema_snapshot(database.write())
        .await
        .unwrap()
        .table_names()
        .contains(&"legacy_notes")
}

/// Cây tổ chức của khách `a`: gốc và nhánh `north`; trả (gốc, north).
async fn org_tree(app: &TestApp) -> (OrgId, OrgId) {
    let a = app.tenant("a").await.unwrap();
    let north = OrgId::from_uuid(Uuid::now_v7());
    let write = a.database().begin_write().await.unwrap();
    let root = {
        let executor = autoxide_kernel::db::executor_for_tests(&write);
        let root = OrgTree::insert_root(&executor, a.id()).await.unwrap();
        OrgTree::insert(&executor, a.id(), north, root, 8).await.unwrap();
        root
    };
    write.commit().await.unwrap();
    // Event của cây tổ chức phải giao xong trước khi tách (hàng đợi của khách rỗng).
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    (root, north)
}

fn split(north: OrgId) -> RelocationInput {
    RelocationInput::new(RelocationKind::Split, "a".to_owned(), "North goes alone.".to_owned())
        .org_id(Some(north.as_uuid()))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
}

fn merge(root: OrgId) -> RelocationInput {
    RelocationInput::new(
        RelocationKind::Merge,
        "a-north".to_owned(),
        "North comes back.".to_owned(),
    )
    .into(Some("a".to_owned()))
    .under_org(Some(root.as_uuid()))
}

/// Giao hết event đang chờ (hàng đợi của khách phải rỗng) rồi chạy lượt `input` tới cuối.
async fn run(app: &TestApp, service: &TenantRelocations, input: &RelocationInput) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    let started = service.start(Actor::system(), input, None, false).await.unwrap();
    let done = service.run(started.id, "test").await.unwrap();
    assert_eq!(done.state, "done", "{done:?}");
}

/// Tách: module tắt chỉ có bảng ở nguồn. Kế hoạch đếm dòng của nó ở nguồn và không tạo bảng ở đích; lượt chạy
/// thật tạo bảng ở đích rồi tách bình thường.
#[tokio::test]
async fn ke_hoach_tach_dem_bang_module_nghi_chi_o_nguon() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Legacy).await;
        install_legacy(&app).await;
        let (_, north) = org_tree(&app).await;
        let a = app.tenant("a").await.unwrap();
        add_note(&a, Uuid::now_v7()).await;
        add_note(&a, Uuid::now_v7()).await;
        let spare = placement(&app, "spare").await;
        assert!(!has_legacy(&spare).await);

        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let legacy = plan.tables.iter().find(|table| table.table == "legacy_notes");
        assert_eq!(legacy.map(|table| table.rows), Some(2), "{plan:?}");
        assert!(!has_legacy(&spare).await, "a dry run creates no table");

        run(&app, &service, &split(north)).await;
        assert!(has_legacy(&spare).await, "a real run brings the turned-off module's tables");
        assert_eq!(
            count(app.database(), a.id(), None).await,
            2,
            "the source tenant keeps its rows"
        );
    })
    .await
    .unwrap();
}

/// Chiều ngược của tách: nguồn chưa từng có bảng của module tắt, đích thì có. Kế hoạch không đổi schema ở nguồn;
/// lượt chạy thật tạo bảng ở nguồn rồi tách bình thường.
#[tokio::test]
async fn tach_khi_chi_dich_co_bang_module_nghi() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Legacy).await;
        let (_, north) = org_tree(&app).await;
        let spare = placement(&app, "spare").await;
        Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap().up(&spare).await.unwrap();

        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert!(!has_legacy(app.database()).await, "a dry run changes no schema");
        run(&app, &service, &split(north)).await;
        assert!(has_legacy(app.database()).await);
    })
    .await
    .unwrap();
}

/// Chiều ngược của gộp: nhánh tách ra ở nơi chưa có bảng của module tắt, khách nhận (đích) thì có. Kế hoạch không
/// đổi schema ở nguồn; lượt chạy thật gộp bình thường.
#[tokio::test]
async fn gop_khi_chi_dich_co_bang_module_nghi() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Legacy).await;
        let (root, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        run(&app, &service, &split(north)).await;
        let spare = placement(&app, "spare").await;
        assert!(!has_legacy(&spare).await);
        install_legacy(&app).await;
        let a = app.tenant("a").await.unwrap();
        add_note(&a, Uuid::now_v7()).await;

        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert!(!has_legacy(&spare).await, "a dry run changes no schema");
        run(&app, &service, &merge(root)).await;
        assert_eq!(
            count(app.database(), a.id(), None).await,
            1,
            "the receiving tenant keeps its rows"
        );
    })
    .await
    .unwrap();
}

/// Gộp: module tắt chỉ có bảng ở nhánh tách ra (nguồn của lượt gộp). Kế hoạch đếm dòng của nó ở nguồn và không
/// tạo bảng ở khách nhận; lượt chạy thật tạo bảng ở đó rồi gộp, dòng về khách nhận.
#[tokio::test]
async fn ke_hoach_gop_dem_bang_module_nghi_chi_o_nguon() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Legacy).await;
        let (root, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        run(&app, &service, &split(north)).await;
        let spare = placement(&app, "spare").await;
        Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap().up(&spare).await.unwrap();
        let north_tenant = app.tenant("a-north").await.unwrap();
        add_note(&north_tenant, Uuid::now_v7()).await;

        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let legacy = plan.tables.iter().find(|table| table.table == "legacy_notes");
        assert_eq!(legacy.map(|table| table.rows), Some(1), "{plan:?}");
        assert!(!has_legacy(app.database()).await, "a dry run creates no table");

        run(&app, &service, &merge(root)).await;
        let a = app.tenant("a").await.unwrap();
        assert_eq!(
            count(app.database(), a.id(), None).await,
            1,
            "the rows come back with the branch"
        );
    })
    .await
    .unwrap();
}

/// Lệch phiên bản migration của module tắt giữa hai database: nguồn ở bản cũ (`m0001`), đích ở bản mới. Kế hoạch
/// không đổi schema và báo nguồn còn migration chờ; sau `migrate up` (áp migration của module tắt nơi nó đã chạy)
/// lượt dời chạy xong, dòng tới đích với cột mới.
#[tokio::test]
async fn doi_khach_khi_module_nghi_lech_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app_with(test, LegacyV2).await;
        install_legacy(&app).await;
        let spare = placement(&app, "spare").await;
        let current = app.modules().migrator().unwrap();
        Modules::new(vec![Box::new(LegacyV2)])
            .unwrap()
            .migrator()
            .unwrap()
            .up(&spare)
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        add_note(&a, Uuid::now_v7()).await;

        let moves = app.api::<TenantMoves>().unwrap();
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(!plan.ready, "the source is a migration behind: {plan:?}");
        let pending = current.pending(app.database()).await.unwrap();
        assert!(pending.iter().any(|state| state.module == "legacy"), "{pending:?}");

        current.up(app.database()).await.unwrap();
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let started = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        let done = moves.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(count(&spare, a.id(), None).await, 1);
        assert_eq!(count(app.database(), a.id(), None).await, 0);
    })
    .await
    .unwrap();
}
