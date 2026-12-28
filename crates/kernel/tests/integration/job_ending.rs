//! Kết thúc một job hỏng hẳn (móc `gave_up`, dòng theo dõi, event báo người yêu cầu) khi có việc khác xảy ra cùng lúc: người
//! vận hành chạy lại job, khách đang được dời. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(serde::Serialize)]
struct Boom;

impl Job for Boom {
    const KIND: &'static str = "demo.boom";
}

/// Bộ chạy lỗi khi `fail`; móc `gave_up` đứng chờ `go` khi `hold`.
#[derive(Default)]
struct Runner {
    fail: AtomicBool,
    hold: AtomicBool,
    entered: Notify,
    go: Notify,
    gave_up: AtomicUsize,
}

struct Handler(Arc<Runner>);

#[async_trait::async_trait]
impl JobHandler for Handler {
    async fn run(&self, _: &JobContext) -> Result<(), Error> {
        if self.0.fail.load(Ordering::SeqCst) {
            return Err(Error::internal("the partner did not answer"));
        }
        Ok(())
    }

    async fn gave_up(&self, _: &JobContext, _: &str) {
        self.0.gave_up.fetch_add(1, Ordering::SeqCst);
        if self.0.hold.load(Ordering::SeqCst) {
            self.0.entered.notify_one();
            self.0.go.notified().await;
        }
    }
}

struct Demo(Arc<Mutex<Option<JobQueue>>>, Arc<Runner>);

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| helper_tables(plan, "demo", &[HelperTable::Jobs]),
                |plan| drop_helper_tables(plan, "demo", &[HelperTable::Jobs]),
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<JobQueue>()?);
        context.job(JobRegistration::new(Boom::KIND, Arc::new(Handler(self.1.clone()))))?;
        Ok(())
    }
}

/// App có một job `demo.boom` (một lần thử, có người yêu cầu) đang chờ ở khách `t`; bộ chạy đang lỗi.
async fn queued(test: &TestDatabase) -> (TestApp, Arc<Runner>, Uuid) {
    let (queue, runner) = (Arc::new(Mutex::new(None)), Arc::new(Runner::default()));
    runner.fail.store(true, Ordering::SeqCst);
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .tenant("t")
        .placement("spare")
        .module(Demo(queue.clone(), runner.clone()))
        .build()
        .await
        .unwrap();
    let jobs = queue.lock().unwrap().clone().unwrap();
    let tenant = app.tenant("t").await.unwrap();
    let tx = tenant.db().begin_write().await.unwrap();
    let once = EnqueueOptions::default().max_attempts(1);
    let id = jobs.enqueue(&tx, &tenant, &Boom, once).await.unwrap().unwrap();
    let asked = Some(Uuid::from_u128(2));
    let (kind, label) = (Boom::KIND, "Demo job");
    autoxide_kernel::unstable::job::runs::track(&tx, &tenant, "demo", id, kind, label, asked, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (app, runner, id)
}

/// Trạng thái của dòng theo dõi job `id`, và số event `kernel.job_finished` ở `database`.
async fn outcome(database: &Database, id: Uuid) -> (String, i64) {
    let status = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_job_runs"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let events = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.job_finished"))
        .to_owned();
    let read = database.write();
    let status = read.query_one(&status).await.unwrap().unwrap().try_get("", "status").unwrap();
    (status, read.query_one(&events).await.unwrap().unwrap().try_get("", "n").unwrap())
}

async fn work(app: &TestApp) {
    app.modules().worker(1).unwrap().run_once().await.unwrap();
}

/// Người vận hành chạy lại job lúc móc của lần hỏng còn đang chạy: kết quả của lần chạy lại là kết quả của job.
#[tokio::test]
async fn chay_lai_luc_moc_dang_chay_thi_giu_ket_qua_lan_sau() {
    TestDatabase::run(async |test| {
        let (app, runner, id) = queued(test).await;
        runner.hold.store(true, Ordering::SeqCst);
        // Lượt đầu của worker chạy job, chờ cả phần kết thúc của nó.
        let first = app.modules().worker(1).unwrap();
        let failed = async { while first.run_once().await.unwrap() > 0 {} };
        let again = async {
            runner.entered.notified().await;
            runner.fail.store(false, Ordering::SeqCst);
            let worker = app.modules().worker(1).unwrap();
            worker.retry("demo", id).await.unwrap();
            while worker.run_once().await.unwrap() > 0 {}
            assert_eq!(outcome(app.database(), id).await, ("succeeded".to_owned(), 1));
            runner.go.notify_one();
        };
        tokio::join!(failed, again);
        assert_eq!(outcome(app.database(), id).await, ("succeeded".to_owned(), 1));
        assert_eq!(runner.gave_up.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

/// Tiến trình chết ở lần thử cuối, rồi khách được dời: job đợi tới khi khách phục vụ lại rồi mới kết thúc, ở chỗ mới — móc
/// chạy đúng một lần, người yêu cầu được báo.
#[tokio::test]
async fn khach_dang_doi_thi_ket_thuc_job_sau() {
    TestDatabase::run(async |test| {
        let (app, runner, id) = queued(test).await;
        let past = Timestamp::now() - jiff::SignedDuration::from_mins(10);
        let crashed = Query::update()
            .table(Alias::new("demo_jobs"))
            .value(Alias::new("attempts"), 1)
            .value(Alias::new("claimed_by"), "dead-worker")
            .value(Alias::new("claimed_until"), past)
            .to_owned();
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "t", "spare", false, false).await.unwrap().id;
        app.skip_move_wait().await.unwrap();
        app.database().write().execute(&crashed).await.unwrap();
        for _ in 0..2 {
            work(&app).await;
            assert_eq!(outcome(app.database(), id).await, ("queued".to_owned(), 0));
        }
        assert_eq!(runner.gave_up.load(Ordering::SeqCst), 0);
        // Dòng của job đã sang database đích mà khách chưa chuyển: lượt quét ở đích cũng để nó lại.
        while moves.step(moving, "test").await.unwrap().state != "copied" {}
        work(&app).await;
        assert_eq!(runner.gave_up.load(Ordering::SeqCst), 0);
        // Job không giữ chân lượt dời.
        assert_eq!(moves.run(moving, "test").await.unwrap().state, "done");
        let tenant = app.tenant("t").await.unwrap().id();
        app.registry().invalidate(tenant);
        let spare = app.tenant("t").await.unwrap().database().clone();
        work(&app).await;
        assert_eq!(outcome(&spare, id).await, ("failed".to_owned(), 1));
        work(&app).await;
        assert_eq!(outcome(&spare, id).await, ("failed".to_owned(), 1));
        assert_eq!(runner.gave_up.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

/// Nhiều job chưa kết thúc của một khách đang dời không chiếm chỗ của khách khác trong cùng bảng.
#[tokio::test]
async fn khach_dang_doi_khong_giu_cho_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let runner = Arc::new(Runner::default());
        let app = TestApp::builder(test)
            .tenant("t")
            .tenant("other")
            .placement("spare")
            .module(Demo(queue.clone(), runner.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let moves = app.api::<TenantMoves>().unwrap();
        // Nhiều hơn số job một lượt quét xử lý (100).
        for (slug, count) in [("t", 101), ("other", 1)] {
            let tenant = app.tenant(slug).await.unwrap();
            let tx = tenant.db().begin_write().await.unwrap();
            for _ in 0..count {
                let once = EnqueueOptions::default().max_attempts(1);
                jobs.enqueue(&tx, &tenant, &Boom, once).await.unwrap().unwrap();
            }
            tx.commit().await.unwrap();
        }
        let past = Timestamp::now() - jiff::SignedDuration::from_mins(10);
        let unended = Query::update()
            .table(Alias::new("demo_jobs"))
            .value(Alias::new("attempts"), 1)
            .value(Alias::new("failed_at"), past)
            .value(Alias::new("claimed_by"), "dead-worker")
            .value(Alias::new("claimed_until"), past)
            .to_owned();
        moves.start(Actor::system(), "t", "spare", false, false).await.unwrap();
        app.registry().invalidate(app.tenant("t").await.unwrap().id());
        app.database().write().execute(&unended).await.unwrap();
        for _ in 0..3 {
            work(&app).await;
        }
        assert_eq!(runner.gave_up.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

/// Job của cả database (lượt dời khách) hỏng hẳn: người vận hành chạy lại được như job của khách.
#[tokio::test]
async fn chay_lai_job_khong_thuoc_khach_nao() {
    TestDatabase::run(async |test| {
        let (app, ..) = queued(test).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "t", "spare", false, true).await.unwrap().id;
        app.skip_move_wait().await.unwrap();
        let jobs = || Expr::col(Alias::new("kind")).eq("kernel.move_tenant");
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_jobs"))
            .and_where(jobs())
            .to_owned();
        let control = app.database().write();
        let job: Uuid =
            control.query_one(&select).await.unwrap().unwrap().try_get("", "id").unwrap();
        let dead = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("failed_at"), Timestamp::now())
            .value(Alias::new("attempts"), Expr::col(Alias::new("max_attempts")))
            .and_where(jobs())
            .to_owned();
        control.execute(&dead).await.unwrap();
        work(&app).await;
        assert_eq!(moves.get("t", moving).await.unwrap().state, "copying");
        let worker = app.modules().worker(1).unwrap();
        worker.retry("kernel", job).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(moves.get("t", moving).await.unwrap().state, "done");
        assert_eq!(worker.retry("kernel", job).await.unwrap_err().code(), "job_not_found");
    })
    .await
    .unwrap();
}
