//! Job và event theo khách: worker chia lượt công bằng giữa các khách, khoá chống trùng theo khách, lịch chạy một lần, bộ
//! phát giao event kèm đúng khách. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, Schedule,
};
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{
    DEFAULT_TENANT, DatabaseRegistry, TenancyConfig, TenancyMode,
};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, ExprTrait as _, Query};
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct Send {
    to: String,
}

impl Job for Send {
    const KIND: &'static str = "reports.send";
}

#[derive(Serialize)]
struct Made {
    title: String,
}

impl Event for Made {
    const NAME: &'static str = "reports.made";
}

/// Một lần chạy job: khách (None = job của cả database) và người nhận trong payload.
type Run = (Option<TenantId>, String);

#[derive(Default)]
struct Recorder {
    runs: Mutex<Vec<Run>>,
    events: Mutex<Vec<(TenantId, String)>>,
}

#[async_trait::async_trait]
impl JobHandler for Recorder {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let to = job.payload["to"].as_str().unwrap_or("schedule").to_owned();
        let tenant = job.tenant.as_ref().map(TenantContext::id);
        self.runs.lock().unwrap().push((tenant, to));
        Ok(())
    }
}

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let title = event.payload["title"].as_str().unwrap_or_default().to_owned();
        self.events.lock().unwrap().push((event.tenant.id(), title));
        Ok(())
    }
}

struct Reports {
    recorder: Arc<Recorder>,
    outbox: Arc<Mutex<Option<Outbox>>>,
    schedules: Vec<Schedule>,
}

impl Module for Reports {
    fn manifest(&self) -> Manifest {
        Manifest::new("reports", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "reports",
                            &[
                                autoxide_kernel::migration::HelperTable::Events,
                                autoxide_kernel::migration::HelperTable::Jobs,
                            ],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "reports",
                            &[
                                autoxide_kernel::migration::HelperTable::Events,
                                autoxide_kernel::migration::HelperTable::Jobs,
                            ],
                        );
                    },
                )]
            })
            .events([EventInfo::new("reports.made", "A report was made.")])
            .schedules(self.schedules.clone())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.outbox.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        context.job(JobRegistration::new("reports.send", self.recorder.clone()))?;
        context.subscribe(Subscription::new("reports.made", self.recorder.clone()))?;
        Ok(())
    }
}

struct Setup {
    control: Database,
    registry: DatabaseRegistry,
    modules: Modules,
    recorder: Arc<Recorder>,
    outbox: Outbox,
}

fn modules(
    recorder: &Arc<Recorder>,
    schedules: Vec<Schedule>,
) -> (Modules, Arc<Mutex<Option<Outbox>>>) {
    let slot = Arc::new(Mutex::new(None));
    let module = Reports { recorder: recorder.clone(), outbox: slot.clone(), schedules };
    (Modules::new(vec![Box::new(module)]).unwrap(), slot)
}

pub(super) async fn connect(url: &str) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    Database::connect(&config.database).await.unwrap()
}

/// Database đã migrate, chế độ `multi`.
async fn setup(test: &TestDatabase, schedules: Vec<Schedule>) -> Setup {
    let recorder = Arc::new(Recorder::default());
    let (mut modules, slot) = modules(&recorder, schedules);
    let control = connect(test.url()).await;
    modules.migrator().unwrap().up(&control).await.unwrap();
    let registry = autoxide_kernel::host::tenancy::registry(
        control.clone(),
        TenancyConfig::with_mode(TenancyMode::Multi),
    );
    modules.start_in(&registry).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Setup { control, registry, modules, recorder, outbox }
}

/// Khách mới, trạng thái active.
async fn tenant(setup: &Setup, slug: &str) -> TenantContext {
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_tenants"))
        .columns(["id", "slug", "name", "status", "created_at", "updated_at"].map(Alias::new))
        .values_panic([
            id.into(),
            slug.into(),
            slug.into(),
            "active".into(),
            now.into(),
            now.into(),
        ])
        .to_owned();
    setup.control.write().execute(&insert).await.unwrap();
    setup.registry.tenant(TenantId::from_uuid(id)).await.unwrap()
}

/// Job lịch của module nội bộ `kernel` ở chế độ `multi`: `kernel.verify_domains`, `kernel.recheck_domains`,
/// `kernel.seed_dormant` và `kernel.usage_upkeep`.
const KERNEL_JOBS: usize = 4;

#[tokio::test]
async fn worker_chia_luot_cong_bang() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new()).await;
        let a = tenant(&setup, "a").await;
        let b = tenant(&setup, "b").await;
        let queue = JobQueue::new("reports");
        // Khách A dồn 1000 job; khách B một job, đưa vào sau cùng.
        let transaction =
            autoxide_testkit::all_tenants(&setup.control).begin_write().await.unwrap();
        for index in 0..1000 {
            let job = Send { to: format!("a-{index}") };
            queue.enqueue(&transaction, &a, &job, EnqueueOptions::default()).await.unwrap();
        }
        transaction.commit().await.unwrap();
        let job = Send { to: "b".to_owned() };
        let write_tx = autoxide_testkit::all_tenants(&setup.control).begin_write().await.unwrap();
        queue.enqueue(&write_tx, &b, &job, EnqueueOptions::default()).await.unwrap();
        write_tx.commit().await.unwrap();

        let worker = setup.modules.worker(4).unwrap();
        // Mỗi module nhận tối đa 4 job một lượt: 4 job của `reports` và các job lịch của kernel (chế độ `multi`).
        assert_eq!(worker.run_once().await.unwrap(), 4 + KERNEL_JOBS.min(4));
        let runs = setup.recorder.runs.lock().unwrap().clone();
        assert!(
            runs.iter().any(|(tenant, to)| *tenant == Some(b.id()) && to == "b"),
            "the job of B ran in the first round: {runs:?}"
        );
        assert_eq!(runs.iter().filter(|(tenant, _)| *tenant == Some(a.id())).count(), 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_trung_unique_key_khac_khach_deu_chay() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new()).await;
        let a = tenant(&setup, "a").await;
        let b = tenant(&setup, "b").await;
        let queue = JobQueue::new("reports");
        let unique = || EnqueueOptions::default().unique_key("daily");
        let write = autoxide_testkit::all_tenants(&setup.control).begin_write().await.unwrap();
        let job = |to: &str| Send { to: to.to_owned() };
        assert!(queue.enqueue(&write, &a, &job("a"), unique()).await.unwrap().is_some());
        assert!(queue.enqueue(&write, &b, &job("b"), unique()).await.unwrap().is_some());
        assert!(queue.enqueue(&write, &a, &job("again"), unique()).await.unwrap().is_none());
        write.commit().await.unwrap();

        let worker = setup.modules.worker(8).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 2 + KERNEL_JOBS);
        let mut seen: Vec<_> = setup.recorder.runs.lock().unwrap().iter().cloned().collect();
        seen.sort();
        let mut expected = vec![(Some(a.id()), "a".to_owned()), (Some(b.id()), "b".to_owned())];
        expected.sort();
        assert_eq!(seen, expected);
    })
    .await
    .unwrap();
}

/// Chờ qua mốc ô lịch kế tiếp nếu chỉ còn dưới một phút tới đó. Lịch xếp job theo ô thời gian tính từ đồng hồ thật
/// (ô 600 giây và 3600 giây cùng sang ô mới ở mốc 10 phút / đầu giờ): test đếm job của "cùng một ô" mà chạy vắt qua mốc
/// thì thấy thêm job của ô mới — đúng hành vi, không phải lịch chạy trùng (CI đỏ đúng lúc 05:00:01).
pub(super) async fn clear_of_schedule_boundary() {
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    let left = 600 - now.rem_euclid(600);
    if left < 60 {
        tokio::time::sleep(std::time::Duration::from_secs(left.unsigned_abs() + 1)).await;
    }
}

#[tokio::test]
async fn lich_chay_mot_lan() {
    TestDatabase::run(async |test| {
        let schedule = Schedule::new("reports.nightly", "reports.send", Duration::from_secs(3600));
        let setup = setup(test, vec![schedule]).await;
        clear_of_schedule_boundary().await;
        let worker = setup.modules.worker(8).unwrap();
        // Một job của lịch `reports`, còn lại là lịch của kernel.
        assert_eq!(worker.run_once().await.unwrap(), 1 + KERNEL_JOBS);
        // Lượt sau cùng khoảng: không thêm job nào; worker khác cũng không.
        assert_eq!(worker.run_once().await.unwrap(), 0);
        assert_eq!(setup.modules.worker(4).unwrap().run_once().await.unwrap(), 0);
        let runs = setup.recorder.runs.lock().unwrap().clone();
        assert_eq!(runs, [(None, "schedule".to_owned())]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dispatcher_giao_event_kem_dung_khach() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new()).await;
        let platform = setup.registry.tenant(DEFAULT_TENANT).await.unwrap();
        let far = tenant(&setup, "far").await;
        for (tenant, title) in [(&platform, "platform"), (&far, "far")] {
            let transaction = tenant.db().begin_write().await.unwrap();
            let event = Made { title: title.to_owned() };
            setup.outbox.record(&transaction, tenant, Actor::system(), None, &event).await.unwrap();
            transaction.commit().await.unwrap();
        }
        let job = Send { to: "far".to_owned() };
        let queue = JobQueue::new("reports");
        let write_tx = far.db().begin_write().await.unwrap();
        queue.enqueue(&write_tx, &far, &job, EnqueueOptions::default()).await.unwrap();
        write_tx.commit().await.unwrap();

        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 2);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
        let mut events = setup.recorder.events.lock().unwrap().clone();
        events.sort();
        let mut expected =
            vec![(DEFAULT_TENANT, "platform".to_owned()), (far.id(), "far".to_owned())];
        expected.sort();
        assert_eq!(events, expected);

        assert_eq!(setup.modules.worker(8).unwrap().run_once().await.unwrap(), 1 + KERNEL_JOBS);
        let runs = setup.recorder.runs.lock().unwrap().clone();
        assert_eq!(runs, [(Some(far.id()), "far".to_owned())]);
    })
    .await
    .unwrap();
}

/// Chèn thẳng một dòng event `reports.made` của khách `tenant` (không qua sổ khách), `failed_at` nếu có.
async fn raw_event(setup: &Setup, tenant: Uuid, failed_at: Option<Timestamp>) -> Uuid {
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let insert = Query::insert()
        .into_table(Alias::new("reports_events"))
        .columns(
            [
                "tenant_id",
                "id",
                "name",
                "payload",
                "occurred_at",
                "attempts",
                "next_attempt_at",
                "failed_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            tenant.into(),
            id.into(),
            "reports.made".into(),
            r#"{"title":"raw"}"#.into(),
            now.into(),
            0i32.into(),
            now.into(),
            failed_at.into(),
        ])
        .to_owned();
    setup.control.write().execute(&insert).await.unwrap();
    id
}

/// (failed_at, next_attempt_at) của event `id`; `None` khi dòng đã bị xoá.
async fn event_state(setup: &Setup, id: Uuid) -> Option<(Option<Timestamp>, Timestamp)> {
    let select = Query::select()
        .columns(["failed_at", "next_attempt_at"].map(Alias::new))
        .from(Alias::new("reports_events"))
        .and_where(sea_orm::sea_query::Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = setup.control.read().query_one(&select).await.unwrap()?;
    Some((row.try_get("", "failed_at").unwrap(), row.try_get("", "next_attempt_at").unwrap()))
}

/// Khách của event chưa đọc được (ở đây: dòng khách mang trạng thái lạ — như database chập chờn): event được hoãn, KHÔNG bị đánh dấu hỏng hẳn; đọc được khách rồi thì giao. Trước đây mọi
/// lỗi khi tra khách đều làm event vào dead-letter: mất event vì một lỗi tạm.
#[tokio::test]
async fn tra_khach_loi_tam_thi_hoan_khong_bo_event() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new()).await;
        let tenant = Uuid::now_v7();
        let now = Timestamp::now();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_tenants"))
            .columns(["id", "slug", "name", "status", "created_at", "updated_at"].map(Alias::new))
            .values_panic([
                tenant.into(),
                "odd".into(),
                "odd".into(),
                "not_a_status".into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        setup.control.write().execute(&insert).await.unwrap();
        let event = raw_event(&setup, tenant, None).await;
        // Khách không tồn tại: event đó không bao giờ giao được, vào dead-letter như trước.
        let orphan = raw_event(&setup, Uuid::now_v7(), None).await;

        let dispatcher = setup.modules.dispatcher().unwrap();
        dispatcher.run_once().await.unwrap();
        let (failed_at, next) = event_state(&setup, event).await.unwrap();
        assert_eq!(failed_at, None, "the event was dropped over a tenant it could not read now");
        assert!(next > Timestamp::now(), "the event waits before the next try");
        assert!(event_state(&setup, orphan).await.unwrap().0.is_some());

        // Khách đọc được rồi: tới lượt thì giao.
        let fix = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("status"), "active")
            .and_where(sea_orm::sea_query::Expr::col(Alias::new("id")).eq(tenant))
            .to_owned();
        setup.control.write().execute(&fix).await.unwrap();
        let due = Query::update()
            .table(Alias::new("reports_events"))
            .value(Alias::new("next_attempt_at"), Timestamp::now())
            .and_where(sea_orm::sea_query::Expr::col(Alias::new("id")).eq(event))
            .to_owned();
        setup.control.write().execute(&due).await.unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        let events = setup.recorder.events.lock().unwrap().clone();
        assert_eq!(events, [(TenantId::from_uuid(tenant), "raw".to_owned())]);
    })
    .await
    .unwrap();
}

/// Event và lượt thử lại theo bên nhận đã hỏng hẳn (dead-letter) giữ 90 ngày cho người vận hành xem rồi bị dọn.
#[tokio::test]
async fn event_dead_letter_qua_han_bi_don() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new()).await;
        let day = jiff::SignedDuration::from_hours(24);
        let now = Timestamp::now();
        let old = raw_event(&setup, DEFAULT_TENANT.as_uuid(), Some(now - day * 91)).await;
        let recent = raw_event(&setup, DEFAULT_TENANT.as_uuid(), Some(now - day * 89)).await;
        let retry = |event: Uuid, failed: Timestamp| {
            Query::insert()
                .into_table(Alias::new("kernel_event_deliveries"))
                .columns(
                    [
                        "id",
                        "tenant_id",
                        "module",
                        "event_id",
                        "subscriber",
                        "attempts",
                        "next_attempt_at",
                        "failed_at",
                        "created_at",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    Uuid::now_v7().into(),
                    DEFAULT_TENANT.as_uuid().into(),
                    "reports".into(),
                    event.into(),
                    "reports".into(),
                    10i32.into(),
                    failed.into(),
                    failed.into(),
                    failed.into(),
                ])
                .to_owned()
        };
        for (event, failed) in [(old, now - day * 91), (recent, now - day * 89)] {
            setup.control.write().execute(&retry(event, failed)).await.unwrap();
        }

        // Bộ phát mới: lượt dọn đầu tiên chạy ngay.
        setup.modules.dispatcher().unwrap().run_once().await.unwrap();
        assert!(event_state(&setup, old).await.is_none());
        assert!(event_state(&setup, recent).await.is_some());
        let select = Query::select()
            .column(Alias::new("event_id"))
            .from(Alias::new("kernel_event_deliveries"))
            .to_owned();
        let left: Vec<Uuid> = setup
            .control
            .read()
            .query_all(&select)
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get("", "event_id").unwrap())
            .collect();
        assert_eq!(left, [recent]);
    })
    .await
    .unwrap();
}
