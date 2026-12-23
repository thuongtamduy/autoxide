//! Chế độ "nghỉ" khi tách / gộp / dời khách: bảng của module tắt chỉ có ở một đầu, hay ở hai đầu với
//! phiên bản migration khác nhau. Kế hoạch (dry run) không đổi schema và đếm cả dòng của module tắt chỉ có ở nguồn;
//! lượt chạy thật đưa hai đầu về cùng migration rồi chép. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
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
    autoxide_testkit::schema_snapshot(database)
        .await
        .unwrap()
        .table_names()
        .contains(&"legacy_notes")
}

/// Cây tổ chức của khách `a`: gốc và nhánh `north`; trả (gốc, north).
pub(super) async fn org_tree(app: &TestApp) -> (OrgId, OrgId) {
    let a = app.tenant("a").await.unwrap();
    let north = OrgId::from_uuid(Uuid::now_v7());
    let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
    let root = {
        let root = OrgTree::insert_root(&write, a.id()).await.unwrap();
        OrgTree::insert(&write, a.id(), north, root, 8).await.unwrap();
        root
    };
    write.commit().await.unwrap();
    // Event của cây tổ chức phải giao xong trước khi tách (hàng đợi của khách rỗng).
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    (root, north)
}

pub(super) fn split(north: OrgId) -> RelocationInput {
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
async fn run(app: &TestApp, service: &TenantRelocations, input: &RelocationInput) -> Uuid {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    let started = service.start(Actor::system(), input, None, false).await.unwrap();
    let done = service.run(started.id, "test").await.unwrap();
    assert_eq!(done.state, "done", "{done:?}");
    started.id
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

/// Module `queued` có hàng đợi job; tắt, chỉ job dọn theo hạn `queued.sweep` còn chạy.
pub(super) struct Queued;

struct Sweep;

#[async_trait::async_trait]
impl autoxide_kernel::job::JobHandler for Sweep {
    async fn run(
        &self,
        _job: &autoxide_kernel::job::JobContext,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

impl Module for Queued {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("queued", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "queued",
                        &[
                            autoxide_kernel::migration::HelperTable::Events,
                            autoxide_kernel::migration::HelperTable::Jobs,
                        ],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "queued",
                        &[
                            autoxide_kernel::migration::HelperTable::Events,
                            autoxide_kernel::migration::HelperTable::Jobs,
                        ],
                    );
                },
            )]
        })
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            "queued.sweep",
            std::sync::Arc::new(Sweep),
        ))
    }
}

#[derive(serde::Serialize)]
pub(super) struct Export;

impl autoxide_kernel::job::Job for Export {
    const KIND: &'static str = "queued.export";
}

#[derive(serde::Serialize)]
pub(super) struct SweepJob;

impl autoxide_kernel::job::Job for SweepJob {
    const KIND: &'static str = "queued.sweep";
}

/// Job của module tắt mà không ai chạy (job cũ từ hồi module bật, như `forms.export`) không giữ bước rút hàng đợi
/// của tách / gộp tới hết giờ: kế hoạch không đếm nó, lượt chạy thật xong, job đó nằm lại ở nguồn. Job dọn theo hạn
/// của module (vẫn chạy khi tắt) thì vẫn được đếm.
#[tokio::test]
async fn job_cu_cua_module_nghi_khong_chan_buoc_rut_hang_doi() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Queued).await;
        Modules::new(vec![Box::new(Queued)])
            .unwrap()
            .migrator()
            .unwrap()
            .up(app.database())
            .await
            .unwrap();
        let (_, north) = org_tree(&app).await;
        let a = app.tenant("a").await.unwrap();
        let queue = autoxide_kernel::job::JobQueue::new("queued");
        let transaction = a.db().begin_write().await.unwrap();
        queue.enqueue(&transaction, &a, &Export, Default::default()).await.unwrap();
        transaction.commit().await.unwrap();

        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        let jobs = plan.tables.iter().find(|table| table.table == "queued_jobs");
        assert_eq!(jobs.map(|table| table.rows), Some(0), "{plan:?}");
        assert!(
            plan.warnings.iter().any(|warning| warning.code == "relocation_dormant_queue"
                && warning.table == "queued_jobs"),
            "{plan:?}"
        );

        // Job dọn theo hạn đang chờ: được đếm (worker vẫn chạy nó khi module tắt).
        let transaction = a.db().begin_write().await.unwrap();
        let sweep =
            queue.enqueue(&transaction, &a, &SweepJob, Default::default()).await.unwrap().unwrap();
        transaction.commit().await.unwrap();
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        let jobs = plan.tables.iter().find(|table| table.table == "queued_jobs");
        assert_eq!(jobs.map(|table| table.rows), Some(1), "{plan:?}");
        let delete = Query::delete()
            .from_table(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("id")).eq(sweep))
            .to_owned();
        app.database().write().execute(&delete).await.unwrap();

        let run_id = run(&app, &service, &split(north)).await;
        let left = Query::select()
            .column(Alias::new("kind"))
            .from(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .to_owned();
        let rows = app.database().write().query_all(&left).await.unwrap();
        assert_eq!(rows.len(), 1, "the old job stays at the source");
        // Không chạy về sau dưới khách nguồn (dữ liệu của nó có thể đã đi): thất bại, có lý do, vào dead-letter.
        let failed = Query::select()
            .column(Alias::new("last_error"))
            .from(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
            .to_owned();
        let rows = app.database().write().query_all(&failed).await.unwrap();
        assert_eq!(rows.len(), 1);
        let reason: Option<String> = rows[0].try_get("", "last_error").unwrap();
        // Đúng chuỗi mà `fail` dùng để gỡ dấu (khớp nguyên văn, kèm ID lượt): lệch là gỡ dấu không khớp gì.
        let expected = format!(
            "the tenant was split or merged (run {run_id}) while this module was turned off; this work was left \
             behind and never ran"
        );
        assert_eq!(reason.as_deref(), Some(expected.as_str()));
    })
    .await
    .unwrap();
}

/// Kiểm của module bật khi `refuse` là true (test đổi giữa chừng).
struct Refuse(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[async_trait::async_trait]
impl autoxide_kernel::unstable::tenancy::RelocationCheck for Refuse {
    async fn refusals(
        &self,
        _context: &autoxide_kernel::unstable::tenancy::RelocationContext,
    ) -> Result<Vec<autoxide_kernel::error::Error>, autoxide_kernel::error::Error> {
        if !self.0.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        Ok(vec![autoxide_kernel::error::Error::conflict(
            "test.refused",
            "Refused by the test check.",
        )])
    }
}

/// `RelocationCheck` từ chối: kế hoạch nêu lý do, bắt đầu bị từ chối; từ chối lần cuối ở bước đóng băng thì lượt
/// `failed` trước khi chép, khách phục vụ lại, và việc của module tắt KHÔNG bị đánh dấu thất bại (lượt không xảy ra) —
/// kể cả khi lần chạy trước đã đánh dấu rồi chết.
#[tokio::test]
async fn kiem_cua_module_tu_choi_o_buoc_dong_bang_khong_de_lai_gi() {
    TestDatabase::run(async |test| {
        let refuse = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let check: std::sync::Arc<dyn autoxide_kernel::unstable::tenancy::RelocationCheck> =
            std::sync::Arc::new(Refuse(refuse.clone()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
            .module_turned_off(Queued)
            .contribute::<dyn autoxide_kernel::unstable::tenancy::RelocationCheck>(check)
            .tenant("a")
            .placement("spare")
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        Modules::new(vec![Box::new(Queued)])
            .unwrap()
            .migrator()
            .unwrap()
            .up(app.database())
            .await
            .unwrap();
        let (_, north) = org_tree(&app).await;
        let a = app.tenant("a").await.unwrap();
        let queue = autoxide_kernel::job::JobQueue::new("queued");
        let transaction = a.db().begin_write().await.unwrap();
        queue.enqueue(&transaction, &a, &Export, Default::default()).await.unwrap();
        queue.enqueue(&transaction, &a, &Export, Default::default()).await.unwrap();
        transaction.commit().await.unwrap();

        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        assert!(plan.blocking.iter().any(|reason| reason.code == "test.refused"), "{plan:?}");
        let refused = service.start(Actor::system(), &split(north), None, false).await.unwrap_err();
        assert_eq!(refused.code(), "test.refused");

        // Kế hoạch qua, rồi lần kiểm cuối bước đóng băng từ chối.
        refuse.store(false, std::sync::atomic::Ordering::SeqCst);
        let started = service.start(Actor::system(), &split(north), None, false).await.unwrap();
        refuse.store(true, std::sync::atomic::Ordering::SeqCst);
        // Mô phỏng lần chạy trước chết SAU khi đã đánh dấu việc của module tắt, TRƯỚC khi lượt thành `frozen`: dấu
        // ghi ID lượt; lần chạy lại bị từ chối thì gỡ đúng dấu đó.
        let note = format!(
            "the tenant was split or merged (run {}) while this module was turned off; this work was left behind \
             and never ran",
            started.id
        );
        // Job thứ hai thất bại vì lý do khác (đối chứng): gỡ dấu không được đụng tới nó.
        let ids = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .order_by(Alias::new("id"), sea_orm::Order::Asc)
            .to_owned();
        let ids: Vec<Uuid> = app
            .database()
            .write()
            .query_all(&ids)
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get("", "id").unwrap())
            .collect();
        assert_eq!(ids.len(), 2);
        for (id, error) in [(ids[0], note.as_str()), (ids[1], "boom")] {
            let mark = Query::update()
                .table(Alias::new("queued_jobs"))
                .value(Alias::new("failed_at"), autoxide_kernel::time::Timestamp::now())
                .value(Alias::new("last_error"), error)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned();
            app.database().write().execute(&mark).await.unwrap();
        }
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(stopped.error.as_deref().unwrap_or_default().contains("Refused by the test check"));
        assert!(stopped.tables.is_empty(), "nothing copied: {stopped:?}");
        app.registry().invalidate(a.id());
        let a = app.tenant("a").await.unwrap();
        assert_eq!(a.status(), autoxide_kernel::unstable::tenancy::TenantStatus::Active);
        assert!(app.tenant("a-north").await.is_err(), "the new tenant was not created");
        let failed = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
            .to_owned();
        let rows = app.database().write().query_all(&failed).await.unwrap();
        let failed: Vec<Uuid> = rows.iter().map(|row| row.try_get("", "id").unwrap()).collect();
        assert_eq!(failed, [ids[1]], "only the job that failed for its own reason stays failed");
        // Còn đúng một job, chưa đánh dấu: phân biệt "không bị đánh dấu" với "bị xoá".
        let waiting = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("queued_jobs"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .and_where(Expr::col(Alias::new("failed_at")).is_null())
            .to_owned();
        let rows = app.database().write().query_all(&waiting).await.unwrap();
        assert_eq!(rows.len(), 1, "the job this run marked waits again");
    })
    .await
    .unwrap();
}

/// Module tắt `legacy` (cùng bảng, cùng migration với [`Legacy`]) đăng ký kiểm trần số ghi chú của khách nhận khi gộp
/// trong `dormant`.
struct CappedLegacy(i64);

impl Module for CappedLegacy {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        Legacy.manifest()
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.relocation_check(std::sync::Arc::new(NotesCap(self.0)));
        Legacy.dormant(context)
    }
}

struct NotesCap(i64);

#[async_trait::async_trait]
impl autoxide_kernel::unstable::tenancy::RelocationCheck for NotesCap {
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(
        &self,
        context: &autoxide_kernel::unstable::tenancy::RelocationContext,
    ) -> Result<Vec<autoxide_kernel::error::Error>, autoxide_kernel::error::Error> {
        // Kernel chỉ hỏi khi nguồn có bảng; đích có thể chưa có (khi đó không giữ ghi chú nào).
        let incoming = count(context.source(), context.source_tenant(), None).await;
        let kept = if context.target_has_module("legacy").await? {
            count(context.target(), context.target_tenant(), None).await
        } else {
            0
        };
        Ok(if incoming + kept > self.0 {
            vec![autoxide_kernel::error::Error::conflict("legacy.notes_cap", "Too many notes.")]
        } else {
            Vec::new()
        })
    }
}

/// Module tắt vẫn kiểm lượt gộp (`DormantContext::relocation_check`): nguồn chưa có bảng của nó thì kernel không hỏi
/// (không dòng nào đi); nguồn có, đích chưa có thì kiểm vẫn chạy và từ chối khi vượt trần; xoá bớt thì gộp được.
#[tokio::test]
async fn module_nghi_van_kiem_luot_gop() {
    TestDatabase::run(async |test| {
        let app = app_with(test, CappedLegacy(1)).await;
        let (root, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        run(&app, &service, &split(north)).await;
        // Không database nào có bảng `legacy_notes`: kiểm mà chạy sẽ lỗi (bảng không có) — kernel không hỏi.
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");

        let spare = placement(&app, "spare").await;
        Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap().up(&spare).await.unwrap();
        let north_tenant = app.tenant("a-north").await.unwrap();
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        add_note(&north_tenant, first).await;
        add_note(&north_tenant, second).await;
        assert!(!has_legacy(app.database()).await, "the receiving tenant has no legacy tables");
        let plan = service.plan(&merge(root), Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        assert!(plan.blocking.iter().any(|reason| reason.code == "legacy.notes_cap"), "{plan:?}");
        let refused = service.start(Actor::system(), &merge(root), None, false).await.unwrap_err();
        assert_eq!(refused.code(), "legacy.notes_cap");

        let delete = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("user_id")).eq(second))
            .to_owned();
        spare.write().execute(&delete).await.unwrap();
        run(&app, &service, &merge(root)).await;
        let a = app.tenant("a").await.unwrap();
        assert_eq!(count(app.database(), a.id(), None).await, 1);
    })
    .await
    .unwrap();
}

/// Module tắt `legacy` bỏ lại ghi chú của một người khi gộp.
struct LeavingLegacy(Uuid);

impl Module for LeavingLegacy {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        Legacy.manifest()
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.relocation_check(std::sync::Arc::new(LeaveNotesOf(self.0)));
        Legacy.dormant(context)
    }
}

struct LeaveNotesOf(Uuid);

#[async_trait::async_trait]
impl autoxide_kernel::unstable::tenancy::RelocationCheck for LeaveNotesOf {
    async fn refusals(
        &self,
        _context: &autoxide_kernel::unstable::tenancy::RelocationContext,
    ) -> Result<Vec<autoxide_kernel::error::Error>, autoxide_kernel::error::Error> {
        Ok(Vec::new())
    }

    async fn narrow(
        &self,
        context: &autoxide_kernel::unstable::tenancy::RelocationContext,
    ) -> Result<autoxide_kernel::unstable::tenancy::Narrowed, autoxide_kernel::error::Error> {
        // Kernel chỉ hỏi khi nguồn có bảng của module.
        count(context.source(), context.source_tenant(), None).await;
        Ok(autoxide_kernel::unstable::tenancy::Narrowed::new().leave_out(
            "legacy_notes",
            "user_id",
            [self.0],
        ))
    }

    // Dòng đã sang, trong transaction chép: đổi chủ của mọi ghi chú vừa tới.
    async fn complete_merge(
        &self,
        _context: &autoxide_kernel::unstable::tenancy::RelocationContext,
        receiving: &autoxide_kernel::db::TenantTx,
    ) -> Result<(), autoxide_kernel::error::Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        receiving
            .sql("UPDATE legacy_notes SET user_id = :user WHERE tenant_id = :tenant")
            .bind("user", COMPLETED)
            .execute()
            .await?;
        Ok(())
    }
}

const COMPLETED: Uuid = Uuid::from_u128(77);

/// Module tắt vẫn thu hẹp dòng của mình khi gộp, kể cả khi database của khách nhận chưa từng có bảng của nó.
#[tokio::test]
async fn module_nghi_van_thu_hep_dong_cua_minh_khi_gop() {
    TestDatabase::run(async |test| {
        let (kept, left) = (Uuid::now_v7(), Uuid::now_v7());
        let app = app_with(test, LeavingLegacy(left)).await;
        let (root, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        run(&app, &service, &split(north)).await;
        assert!(service.plan(&merge(root), Language::En).await.unwrap().ready);
        let spare = placement(&app, "spare").await;
        Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap().up(&spare).await.unwrap();
        let north_tenant = app.tenant("a-north").await.unwrap();
        add_note(&north_tenant, kept).await;
        add_note(&north_tenant, left).await;
        assert!(service.plan(&merge(root), Language::En).await.unwrap().ready);
        run(&app, &service, &merge(root)).await;
        let a = app.tenant("a").await.unwrap();
        assert_eq!(count(app.database(), a.id(), None).await, 1);
        assert_eq!(count(app.database(), a.id(), Some(left)).await, 0);
        assert_eq!(count(app.database(), a.id(), Some(COMPLETED)).await, 1);
    })
    .await
    .unwrap();
}

/// `legacy` bản cũ: tắt, và không khai bảng của nó đi theo thế nào.
struct Undeclared;

impl Module for Undeclared {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        Legacy.manifest().relocation(autoxide_kernel::tenancy::Relocation::new())
    }
}

/// Module tắt không khai bảng vẫn chặn lượt khi nguồn có bảng của nó (dòng cũ còn đó); chưa từng chạy thì không.
#[tokio::test]
async fn module_nghi_khong_khai_bang_thi_chan_luot_tach() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Undeclared).await;
        let (_, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        assert!(service.plan(&split(north), Language::En).await.unwrap().ready);
        install_legacy(&app).await;
        let plan = service.plan(&split(north), Language::En).await.unwrap();
        assert!(!plan.ready);
        assert_eq!(plan.blocking.len(), 1, "{:?}", plan.blocking);
        assert_eq!(plan.blocking[0].code, "tenancy.relocation_table_undeclared");
        assert!(plan.blocking[0].message.contains("legacy_notes"), "{:?}", plan.blocking);
    })
    .await
    .unwrap();
}
