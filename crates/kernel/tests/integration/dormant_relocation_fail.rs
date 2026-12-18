//! Lượt tách / gộp thất bại ở bước đóng băng gỡ đúng dấu "bị bỏ lại" mà nó đặt lên việc của module tắt: qua đường hết
//! giờ rút hàng đợi; và KHÔNG gỡ khi bên chạy đã mất lease (bên đang chạy tiếp cần các dấu đó). Chạy trên cả SQLite
//! và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, OnceLock};

use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, TenantRelocations};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::dormant_relocation::{Export, Queued, SweepJob, org_tree, split};

/// Chuỗi mà bước đóng băng ghi lên việc của module tắt (khớp nguyên văn `left_behind_note` của kernel).
fn note(run: Uuid) -> String {
    format!(
        "the tenant was split or merged (run {run}) while this module was turned off; this work was left behind and \
         never ran"
    )
}

/// App có module `queued` tắt (bảng đã tạo), khách `a` với cây tổ chức, placement `spare`.
async fn app_with(
    test: &TestDatabase,
    drain: &str,
    check: Option<Arc<dyn RelocationCheck>>,
) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", drain)
        .module_turned_off(Queued)
        .tenant("a")
        .placement("spare");
    if let Some(check) = check {
        builder = builder.contribute::<dyn RelocationCheck>(check);
    }
    let app = builder.build().await.unwrap();
    app.skip_relocation_wait().unwrap();
    Modules::new(vec![Box::new(Queued)])
        .unwrap()
        .migrator()
        .unwrap()
        .up(app.database())
        .await
        .unwrap();
    app
}

/// Hai job `queued.export` của khách `a`: job đầu mang dấu của lượt `run` (lần chạy trước chết sau khi đánh dấu), job
/// sau thất bại vì lý do khác (đối chứng). Trả id hai job theo thứ tự.
async fn marked_jobs(app: &TestApp, run: Uuid) -> [Uuid; 2] {
    let a = app.tenant("a").await.unwrap();
    let queue = autoxide_kernel::job::JobQueue::new("queued");
    let transaction = a.db().begin_write().await.unwrap();
    let first =
        queue.enqueue(&transaction, &a, &Export, Default::default()).await.unwrap().unwrap();
    let second =
        queue.enqueue(&transaction, &a, &Export, Default::default()).await.unwrap().unwrap();
    transaction.commit().await.unwrap();
    for (id, error) in [(first, note(run)), (second, "boom".to_owned())] {
        let mark = Query::update()
            .table(Alias::new("queued_jobs"))
            .value(Alias::new("failed_at"), autoxide_kernel::time::Timestamp::now())
            .value(Alias::new("last_error"), error)
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        app.database().write().execute(&mark).await.unwrap();
    }
    [first, second]
}

/// `(id, last_error)` của các job đang thất bại của khách `a`, theo id.
async fn failed_jobs(app: &TestApp) -> Vec<(Uuid, Option<String>)> {
    let a = app.tenant("a").await.unwrap();
    let query = Query::select()
        .columns([Alias::new("id"), Alias::new("last_error")])
        .from(Alias::new("queued_jobs"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
        .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
        .order_by(Alias::new("id"), sea_orm::Order::Asc)
        .to_owned();
    let rows = app.database().write().query_all(&query).await.unwrap();
    rows.iter()
        .map(|row| (row.try_get("", "id").unwrap(), row.try_get("", "last_error").unwrap()))
        .collect()
}

/// Hết giờ rút hàng đợi (job dọn theo hạn của module tắt còn chờ, không worker nào chạy): lượt `failed`, khách phục vụ
/// lại; dấu của lượt được gỡ (job chờ module bật lại), job thất bại vì lý do khác giữ nguyên.
#[tokio::test]
async fn het_gio_rut_hang_doi_go_dau_cua_luot() {
    TestDatabase::run(async |test| {
        let app = app_with(test, "1", None).await;
        let (_, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started = service.start(Actor::system(), &split(north), None, false).await.unwrap();
        let [first, second] = marked_jobs(&app, started.id).await;
        // Job dọn theo hạn tới hạn: bước rút hàng đợi chờ nó, không ai chạy, hết giờ.
        let a = app.tenant("a").await.unwrap();
        let transaction = a.db().begin_write().await.unwrap();
        let queue = autoxide_kernel::job::JobQueue::new("queued");
        queue.enqueue(&transaction, &a, &SweepJob, Default::default()).await.unwrap();
        transaction.commit().await.unwrap();

        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped.error.as_deref().unwrap_or_default().contains("did not run in time"),
            "{stopped:?}"
        );
        assert!(stopped.tables.is_empty(), "nothing copied: {stopped:?}");
        app.registry().invalidate(a.id());
        let a = app.tenant("a").await.unwrap();
        assert_eq!(a.status(), autoxide_kernel::unstable::tenancy::TenantStatus::Active);
        assert_eq!(failed_jobs(&app).await, [(second, Some("boom".to_owned()))]);
        assert_ne!(first, second);
    })
    .await
    .unwrap();
}

/// Kiểm của module mô phỏng một bên chạy khác giành lease giữa lúc bên này đang ở bước đóng băng (bên này treo quá
/// hạn lease), rồi từ chối lượt.
struct StealLease {
    control: Arc<OnceLock<Database>>,
    armed: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl RelocationCheck for StealLease {
    async fn refusals(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<autoxide_kernel::error::Error>, autoxide_kernel::error::Error> {
        if !self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        let _ = context;
        let control = self.control.get().unwrap();
        let until = autoxide_kernel::time::Timestamp::now() + jiff::SignedDuration::from_hours(1);
        let steal = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("runner"), "other")
            .value(Alias::new("runner_until"), until)
            .to_owned();
        control.write().execute(&steal).await.unwrap();
        Ok(vec![autoxide_kernel::error::Error::conflict(
            "test.refused",
            "Refused by the test check.",
        )])
    }
}

/// Bên chạy đã mất lease bị từ chối ở bước đóng băng: KHÔNG gỡ dấu (bên đang giữ lease đã thấy việc đó được đánh dấu
/// và chép tiếp) và không ghi đè trạng thái của lượt.
#[tokio::test]
async fn mat_lease_thi_khong_go_dau_khong_ghi_de() {
    TestDatabase::run(async |test| {
        let control = Arc::new(OnceLock::new());
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let check: Arc<dyn RelocationCheck> =
            Arc::new(StealLease { control: control.clone(), armed: armed.clone() });
        let app = app_with(test, "5", Some(check)).await;
        control.set(app.database().clone()).unwrap();
        let (_, north) = org_tree(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started = service.start(Actor::system(), &split(north), None, false).await.unwrap();
        let [first, second] = marked_jobs(&app, started.id).await;
        armed.store(true, std::sync::atomic::Ordering::SeqCst);

        let error = service.step(started.id, "test").await.unwrap_err();
        assert_eq!(error.code(), "tenancy.relocation_in_progress");
        assert_eq!(
            failed_jobs(&app).await,
            [(first, Some(note(started.id))), (second, Some("boom".to_owned()))],
            "the marks stay for the party that holds the lease"
        );
        let query = Query::select()
            .columns([Alias::new("state"), Alias::new("runner")])
            .from(Alias::new("kernel_relocations"))
            .and_where(Expr::col(Alias::new("id")).eq(started.id))
            .to_owned();
        let row = app.database().write().query_one(&query).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "state").unwrap(), "planned");
        assert_eq!(row.try_get::<Option<String>>("", "runner").unwrap().as_deref(), Some("other"));
    })
    .await
    .unwrap();
}
