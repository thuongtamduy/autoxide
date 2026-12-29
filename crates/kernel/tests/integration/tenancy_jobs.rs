//! Job và event theo khách, trên nhiều database: worker chia lượt công bằng giữa các
//! khách, khoá chống trùng theo khách, lịch chạy mỗi database một lần, bộ phát giao event trên mọi
//! database kèm đúng khách. Chạy trên cả SQLite và Postgres; placement riêng là một database thêm
//! cùng loại (`TestDatabase::extra_database`).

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
use autoxide_kernel::migration::Plan;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{Config, ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{
    DEFAULT_TENANT, DatabaseRegistry, MAIN_PLACEMENT, TenancyConfig, TenancyMode,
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

/// Một lần chạy job: khách (None = job của cả database) và database (URL) đã nhận.
type Run = (Option<TenantId>, String, String);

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
        let database = database_name(&job.database).await;
        self.runs.lock().unwrap().push((tenant, database, to));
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

/// Database này là database nào: đọc dấu đặt sẵn trong bảng `reports_mark`.
async fn database_name(database: &Database) -> String {
    let select =
        Query::select().column(Alias::new("name")).from(Alias::new("reports_mark")).to_owned();
    let row = database.read().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "name").unwrap()
}

struct Reports {
    recorder: Arc<Recorder>,
    outbox: Arc<Mutex<Option<Outbox>>>,
    schedules: Vec<Schedule>,
}

struct CreateMark;

impl autoxide_kernel::migration::Migration for CreateMark {
    fn name(&self) -> &'static str {
        "m0003_create_mark"
    }

    fn up(&self, plan: &mut Plan) {
        plan.sql("CREATE TABLE reports_mark (name TEXT)");
    }

    fn down(&self, plan: &mut Plan) {
        plan.sql("DROP TABLE reports_mark");
    }
}

impl Module for Reports {
    fn manifest(&self) -> Manifest {
        Manifest::new("reports", "")
            .migrations(|| {
                vec![
                    autoxide_testkit::migration(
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
                    ),
                    Box::new(CreateMark),
                ]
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

async fn connect(url: &str) -> (Database, DatabaseConfig) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    (Database::connect(&config.database).await.unwrap(), config.database)
}

/// Migrate `database` và đặt dấu tên `name` cho nó.
async fn prepare(modules: &Modules, database: &Database, name: &str) {
    modules.migrator().unwrap().up(database).await.unwrap();
    let insert = Query::insert()
        .into_table(Alias::new("reports_mark"))
        .columns([Alias::new("name")])
        .values_panic([name.into()])
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

/// Ghi placement `name` (sẵn sàng, URL `url` đã niêm phong như `Placements::add` ghi) vào database điều khiển.
async fn add_placement(control: &Database, test: &TestDatabase, name: &str, url: &str) {
    let now = Timestamp::now();
    let id = Uuid::now_v7();
    // URL lưu đã niêm phong như `Placements::add` ghi: chữ trơn bị từ chối.
    let url = autoxide_kernel::secret::SecretKey::new(control.clone(), None)
        .sealer()
        .await
        .unwrap()
        .seal(
            autoxide_kernel::unstable::tenancy::NO_TENANT,
            autoxide_kernel::unstable::tenancy::PLACEMENT_URL,
            &id.to_string(),
            url.as_bytes(),
        )
        .unwrap();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_placements"))
        .columns(
            [
                "id",
                "name",
                "kind",
                "backend",
                "url_sealed",
                "schema_state",
                "created_at",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            name.into(),
            "dedicated".into(),
            format!("{:?}", test.backend()).to_lowercase().into(),
            url.into(),
            "ready".into(),
            now.into(),
            now.into(),
        ])
        .to_owned();
    control.write().execute(&insert).await.unwrap();
}

/// Database điều khiển + (nếu `placement`) một placement riêng; chế độ `multi`.
async fn setup(test: &TestDatabase, schedules: Vec<Schedule>, placement: bool) -> Setup {
    let recorder = Arc::new(Recorder::default());
    let (mut modules, slot) = modules(&recorder, schedules);
    let (control, base) = connect(test.url()).await;
    prepare(&modules, &control, "main").await;
    if placement {
        let url = test.extra_database().await.unwrap();
        let (other, _) = connect(&url).await;
        prepare(&modules, &other, "p1").await;
        add_placement(&control, test, "p1", &url).await;
    }
    let registry = autoxide_kernel::host::tenancy::registry(
        control.clone(),
        base,
        TenancyConfig::with_mode(TenancyMode::Multi),
    );
    modules.start_in(&registry).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Setup { control, registry, modules, recorder, outbox }
}

/// Khách mới trên placement `placement` (tên), trạng thái active.
async fn tenant(setup: &Setup, slug: &str, placement: Option<&str>) -> TenantContext {
    let placement = match placement {
        None => MAIN_PLACEMENT.as_uuid(),
        Some(name) => {
            let select = Query::select()
                .column(Alias::new("id"))
                .from(Alias::new("kernel_placements"))
                .and_where(sea_orm::sea_query::Expr::col(Alias::new("name")).eq(name))
                .to_owned();
            let row = setup.control.read().query_one(&select).await.unwrap().unwrap();
            row.try_get::<Uuid>("", "id").unwrap()
        }
    };
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_tenants"))
        .columns(
            ["id", "slug", "name", "status", "placement_id", "created_at", "updated_at"]
                .map(Alias::new),
        )
        .values_panic([
            id.into(),
            slug.into(),
            slug.into(),
            "active".into(),
            placement.into(),
            now.into(),
            now.into(),
        ])
        .to_owned();
    setup.control.write().execute(&insert).await.unwrap();
    setup.registry.tenant(TenantId::from_uuid(id)).await.unwrap()
}

/// Job lịch của module nội bộ `kernel` ở chế độ `multi`: `kernel.verify_domains`, `kernel.recheck_domains`,
/// `kernel.expire_sandboxes`, `kernel.seed_dormant` và `kernel.usage_upkeep`, chỉ trên database chính.
const KERNEL_JOBS: usize = 5;

#[tokio::test]
async fn worker_chia_luot_cong_bang() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new(), false).await;
        let a = tenant(&setup, "a", None).await;
        let b = tenant(&setup, "b", None).await;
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
        // Mỗi module nhận tối đa 4 job một lượt: 4 job của `reports` và các job lịch của kernel (chế độ `multi`, database chính).
        assert_eq!(worker.run_once().await.unwrap(), 4 + KERNEL_JOBS.min(4));
        let runs = setup.recorder.runs.lock().unwrap().clone();
        assert!(
            runs.iter().any(|(tenant, _, to)| *tenant == Some(b.id()) && to == "b"),
            "the job of B ran in the first round: {runs:?}"
        );
        assert_eq!(runs.iter().filter(|(tenant, _, _)| *tenant == Some(a.id())).count(), 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_trung_unique_key_khac_khach_deu_chay() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new(), false).await;
        let a = tenant(&setup, "a", None).await;
        let b = tenant(&setup, "b", None).await;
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
        let mut seen: Vec<_> = setup
            .recorder
            .runs
            .lock()
            .unwrap()
            .iter()
            .map(|(tenant, _, to)| (*tenant, to.clone()))
            .collect();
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
async fn lich_chay_mot_lan_moi_database() {
    TestDatabase::run(async |test| {
        let schedule = Schedule::new("reports.nightly", "reports.send", Duration::from_secs(3600));
        let setup = setup(test, vec![schedule], true).await;
        clear_of_schedule_boundary().await;
        let worker = setup.modules.worker(8).unwrap();
        // Lịch `reports` một job mỗi database; lịch của kernel chỉ ở database chính.
        assert_eq!(worker.run_once().await.unwrap(), 2 + KERNEL_JOBS);
        // Lượt sau cùng khoảng: không thêm job nào; worker khác cũng không.
        assert_eq!(worker.run_once().await.unwrap(), 0);
        assert_eq!(setup.modules.worker(4).unwrap().run_once().await.unwrap(), 0);
        let mut runs = setup.recorder.runs.lock().unwrap().clone();
        runs.sort();
        assert_eq!(
            runs,
            [
                (None, "main".to_owned(), "schedule".to_owned()),
                (None, "p1".to_owned(), "schedule".to_owned())
            ]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dispatcher_giao_event_tren_moi_database() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new(), true).await;
        let platform = setup.registry.tenant(DEFAULT_TENANT).await.unwrap();
        let far = tenant(&setup, "far", Some("p1")).await;
        assert_eq!(database_name(far.database()).await, "p1");
        for (tenant, title) in [(&platform, "on main"), (&far, "on p1")] {
            let transaction = tenant.db().begin_write().await.unwrap();
            let event = Made { title: title.to_owned() };
            setup.outbox.record(&transaction, tenant, Actor::system(), None, &event).await.unwrap();
            transaction.commit().await.unwrap();
        }
        // Job của khách trên placement riêng chạy trên database của placement đó.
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
            vec![(DEFAULT_TENANT, "on main".to_owned()), (far.id(), "on p1".to_owned())];
        expected.sort();
        assert_eq!(events, expected);

        assert_eq!(setup.modules.worker(8).unwrap().run_once().await.unwrap(), 1 + KERNEL_JOBS);
        let runs = setup.recorder.runs.lock().unwrap().clone();
        assert_eq!(runs, [(Some(far.id()), "p1".to_owned(), "far".to_owned())]);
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

/// Khách của event chưa đọc được (ở đây: dòng khách mang trạng thái lạ — như database điều khiển chập chờn hay
/// placement chưa mở được): event được hoãn, KHÔNG bị đánh dấu hỏng hẳn; đọc được khách rồi thì giao. Trước đây mọi
/// lỗi khi tra khách đều làm event vào dead-letter: mất event vì một lỗi tạm.
#[tokio::test]
async fn tra_khach_loi_tam_thi_hoan_khong_bo_event() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Vec::new(), false).await;
        let tenant = Uuid::now_v7();
        let now = Timestamp::now();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_tenants"))
            .columns(
                ["id", "slug", "name", "status", "placement_id", "created_at", "updated_at"]
                    .map(Alias::new),
            )
            .values_panic([
                tenant.into(),
                "odd".into(),
                "odd".into(),
                "not_a_status".into(),
                MAIN_PLACEMENT.as_uuid().into(),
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
        let setup = setup(test, Vec::new(), false).await;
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

/// Ghi một event và một job cho mỗi khách trong `tenants`.
async fn work_for(setup: &Setup, tenants: &[&TenantContext]) {
    for tenant in tenants {
        let transaction = tenant.db().begin_write().await.unwrap();
        let event = Made { title: tenant.slug().to_owned() };
        setup.outbox.record(&transaction, tenant, Actor::system(), None, &event).await.unwrap();
        let job = Send { to: tenant.slug().to_owned() };
        JobQueue::new("reports")
            .enqueue(&transaction, tenant, &job, EnqueueOptions::default())
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
}

/// Placement `broken` hỏng (xếp tên trước `p1`): worker và bộ phát vẫn làm việc của database chính và `p1`, lượt sau
/// bỏ qua placement hỏng (đang chờ thử lại) thay vì dừng cả lượt.
async fn broken_placement_skipped(test: &TestDatabase, broken_url: &str) {
    let setup = setup(test, Vec::new(), true).await;
    add_placement(&setup.control, test, "broken", broken_url).await;
    let near = tenant(&setup, "near", None).await;
    let far = tenant(&setup, "far", Some("p1")).await;
    work_for(&setup, &[&near, &far]).await;

    let dispatcher = setup.modules.dispatcher().unwrap();
    assert_eq!(dispatcher.run_once().await.unwrap(), 2);
    assert_eq!(dispatcher.run_once().await.unwrap(), 0);
    let mut events = setup.recorder.events.lock().unwrap().clone();
    events.sort();
    let mut expected = vec![(near.id(), "near".to_owned()), (far.id(), "far".to_owned())];
    expected.sort();
    assert_eq!(events, expected);

    // Hai lượt worker dưới phải cùng một ô lịch: vắt qua mốc 10 phút thì lượt sau thấy job lịch của kernel ở ô mới
    // (CI đỏ "left: 3, right: 0" đúng lúc 15:20:00).
    clear_of_schedule_boundary().await;
    let worker = setup.modules.worker(8).unwrap();
    assert_eq!(worker.run_once().await.unwrap(), 2 + KERNEL_JOBS);
    let mut runs: Vec<_> = setup
        .recorder
        .runs
        .lock()
        .unwrap()
        .iter()
        .filter(|(tenant, _, _)| tenant.is_some())
        .cloned()
        .collect();
    runs.sort();
    let mut expected = vec![
        (Some(near.id()), "main".to_owned(), "near".to_owned()),
        (Some(far.id()), "p1".to_owned(), "far".to_owned()),
    ];
    expected.sort();
    assert_eq!(runs, expected);
    // Lượt sau: placement hỏng đang chờ thử lại, không làm lượt lỗi.
    assert_eq!(worker.run_once().await.unwrap(), 0);
}

#[tokio::test]
async fn placement_khong_mo_duoc_khong_chan_khach_khac() {
    TestDatabase::run(async |test| {
        // Database không mở được: SQLite trong thư mục không tạo được, Postgres ở cổng không ai nghe.
        let url = if format!("{:?}", test.backend()).to_lowercase().contains("sqlite") {
            "sqlite:///dev/null/autoxide-broken.db?mode=rwc"
        } else {
            "postgres://postgres:none@127.0.0.1:1/autoxide_broken"
        };
        broken_placement_skipped(test, url).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn placement_mo_duoc_nhung_hong_khong_chan_khach_khac() {
    TestDatabase::run(async |test| {
        // Mở được nhưng không có bảng nào (database hỏng, khôi phục sai): mọi câu hỏi trên đó lỗi.
        let url = test.extra_database().await.unwrap();
        broken_placement_skipped(test, &url).await;
    })
    .await
    .unwrap();
}
