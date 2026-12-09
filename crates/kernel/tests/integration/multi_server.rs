//! Nhiều máy chủ cùng một database (bước 71 G13 "Chạy nhiều máy chủ cùng lúc"), trên
//! database gate đang chọn: ba "máy chủ" — mỗi cái một pool kết nối riêng (`Database::connect`), một bộ module riêng,
//! một worker và một bộ phát event riêng, như ba tiến trình — khởi động cùng lúc trên database trống rồi cùng làm việc
//! nền thật song song (runtime nhiều thread):
//!
//! - migration: cả ba cùng giữ-rồi-chạy dưới `MigrationLock` như `serve` lúc khởi động; mỗi migration chạy đúng một lần;
//! - job: mỗi job chạy thành công đúng một lần, job lỗi lần đầu được thử lại đúng một lần (có thể ở máy chủ khác); lịch
//!   định kỳ chỉ sinh một job cho mỗi khoảng (bài vắt qua ranh giới giờ thì hai khoảng, mỗi khoảng một job);
//! - event: giao theo từng bên nhận (`kernel_event_deliveries`) — bên nhận ổn định nhận
//!   mỗi event đúng một lần, bên lỗi lần đầu nhận đúng hai lần (lần lỗi và một lần thử lại), không gì vào dead-letter.
//!
//! Ở đây kiểm phần giao việc giữa các tiến trình; claim từng nhánh database có ở `job.rs`, khoá migration ở
//! `migration_lock.rs`, giao theo bên nhận ở `event_per_subscriber.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::host::migration::MigrationLock;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, JobStatus, Schedule,
};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use serde::Serialize;
use uuid::Uuid;

const SERVERS: usize = 3;
/// Số ghi chép mỗi máy chủ tạo; mỗi cái sinh một event và một job trong cùng transaction.
const NOTES_PER_SERVER: usize = 20;
const NOTES: usize = SERVERS * NOTES_PER_SERVER;

const NOTE_CREATED: EventInfo = EventInfo::new("notes.note_created", "A note was created.");

#[derive(Serialize)]
struct NoteCreated {
    index: usize,
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

#[derive(Serialize)]
struct IndexNote {
    index: usize,
}

impl Job for IndexNote {
    const KIND: &'static str = "notes.index";
}

/// Hệ thống bên ngoài dùng chung cho cả ba máy chủ: ghi lại mọi lần được gọi, và hỏng ở lần đầu với những việc được
/// chọn — lần thử lại có thể rơi vào máy chủ khác.
#[derive(Default)]
struct Downstream {
    /// (id việc, có thành công không).
    calls: Mutex<Vec<(Uuid, bool)>>,
    failed_once: Mutex<HashSet<Uuid>>,
    /// Số lần job theo lịch chạy (không mang `index`).
    scheduled: Mutex<usize>,
}

impl Downstream {
    fn call(&self, id: Uuid, fail_first: bool) -> Result<(), Error> {
        let fail = fail_first && self.failed_once.lock().unwrap().insert(id);
        self.calls.lock().unwrap().push((id, !fail));
        if fail { Err(Error::internal("a hiccup downstream")) } else { Ok(()) }
    }

    /// Số lần gọi mỗi việc: (thành công, thất bại).
    fn tally(&self) -> HashMap<Uuid, (usize, usize)> {
        let mut tally: HashMap<Uuid, (usize, usize)> = HashMap::new();
        for (id, ok) in self.calls.lock().unwrap().iter() {
            let entry = tally.entry(*id).or_default();
            if *ok { entry.0 += 1 } else { entry.1 += 1 }
        }
        tally
    }
}

struct IndexHandler(Arc<Downstream>);

#[async_trait::async_trait]
impl JobHandler for IndexHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        match job.payload["index"].as_u64() {
            // Job chẵn hỏng lần đầu.
            Some(index) => self.0.call(job.id, index % 2 == 0),
            None => {
                *self.0.scheduled.lock().unwrap() += 1;
                Ok(())
            }
        }
    }
}

struct ListenerHandler {
    downstream: Arc<Downstream>,
    fail_first: bool,
}

#[async_trait::async_trait]
impl EventHandler for ListenerHandler {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.downstream.call(event.id, self.fail_first)
    }
}

/// Module phát event và xếp job.
struct Notes {
    outbox: Arc<Mutex<Option<Outbox>>>,
    jobs: Arc<Downstream>,
}

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "notes",
                            &[
                                autoxide_kernel::migration::HelperTable::Events,
                                autoxide_kernel::migration::HelperTable::Jobs,
                            ],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "notes",
                            &[
                                autoxide_kernel::migration::HelperTable::Events,
                                autoxide_kernel::migration::HelperTable::Jobs,
                            ],
                        );
                    },
                )]
            })
            .events([NOTE_CREATED])
            .schedules([Schedule::new("notes.reindex", "notes.index", Duration::from_secs(3600))])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.outbox.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        context
            .job(JobRegistration::new("notes.index", Arc::new(IndexHandler(self.jobs.clone()))))?;
        Ok(())
    }
}

/// Module nhận mọi event của `notes`.
struct Listener {
    name: &'static str,
    handler: Arc<ListenerHandler>,
}

impl Module for Listener {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.name, "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new("notes.note_created", self.handler.clone()))?;
        Ok(())
    }
}

/// Các hệ thống bên ngoài, dùng chung cho mọi máy chủ.
#[derive(Default)]
struct World {
    jobs: Arc<Downstream>,
    /// Bên nhận đăng ký trước, hỏng lần đầu với mỗi event.
    flaky: Arc<Downstream>,
    /// Bên nhận ổn định.
    steady: Arc<Downstream>,
}

struct Server {
    database: Database,
    modules: Modules,
    outbox: Outbox,
}

fn config_for(url: &str) -> DatabaseConfig {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    reader.finish(config).unwrap().0
}

fn modules(world: &World, outbox: Arc<Mutex<Option<Outbox>>>) -> Modules {
    Modules::new(vec![
        Box::new(Notes { outbox, jobs: world.jobs.clone() }),
        Box::new(Listener {
            name: "flaky",
            handler: Arc::new(ListenerHandler {
                downstream: world.flaky.clone(),
                fail_first: true,
            }),
        }),
        Box::new(Listener {
            name: "steady",
            handler: Arc::new(ListenerHandler {
                downstream: world.steady.clone(),
                fail_first: false,
            }),
        }),
    ])
    .unwrap()
}

/// Một máy chủ khởi động như `serve` với `AUTOXIDE_MIGRATE_ON_START`: giữ khoá migration, migrate, nhả khoá, khởi động
/// module. Trả máy chủ và số migration chính nó đã chạy.
async fn boot(url: String, world: Arc<World>) -> (Server, usize) {
    let config = config_for(&url);
    let slot = Arc::new(Mutex::new(None));
    let mut modules = modules(&world, slot.clone());
    let lock = MigrationLock::acquire(&config, Duration::from_secs(60)).await.unwrap();
    let database = Database::connect(&config).await.unwrap();
    let applied = modules.migrator().unwrap().up(&database).await.unwrap().len();
    lock.release().await.unwrap();
    modules.start(&database).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    (Server { database, modules, outbox }, applied)
}

/// Ghi chép thứ `index`: event và job trong cùng một transaction.
async fn create_note(server: &Server, index: usize) {
    let tenant = TenantContext::default_on(server.database.clone());
    let transaction = autoxide_testkit::all_tenants(&server.database).begin_write().await.unwrap();
    server
        .outbox
        .record(&transaction, &tenant, Actor::system(), None, &NoteCreated { index })
        .await
        .unwrap();
    JobQueue::new("notes")
        .enqueue(&transaction, &tenant, &IndexNote { index }, EnqueueOptions::default())
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn execute(database: &Database, sql: &str) {
    let backend = database.write().get_database_backend();
    database
        .write()
        .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
}

async fn count(database: &Database, sql: &str) -> i64 {
    let backend = database.read().get_database_backend();
    let row = database
        .read()
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ba_may_chu_khong_giao_trung_viec_nen_va_event() {
    TestDatabase::run(async |test| {
        let world = Arc::new(World::default());

        // 1. Ba máy chủ khởi động cùng lúc trên database trống.
        let boots: Vec<_> = (0..SERVERS)
            .map(|_| tokio::spawn(boot(test.url().to_owned(), world.clone())))
            .collect();
        let mut servers = Vec::new();
        let mut applied = 0;
        for boot in boots {
            let (server, count) = boot.await.unwrap();
            applied += count;
            servers.push(Arc::new(server));
        }
        // Mỗi migration chạy đúng một lần dù ba máy chủ cùng đòi: tổng số migration các máy chủ đã chạy bằng đúng số
        // migration của chương trình, và không còn cái nào chờ.
        let migrator = servers[0].modules.migrator().unwrap();
        assert_eq!(applied, migrator.names().len());
        assert!(migrator.pending(&servers[0].database).await.unwrap().is_empty());

        // 2. Cả ba cùng nhận request ghi: mỗi máy chủ tạo một phần ghi chép, song song.
        let writers: Vec<_> = servers
            .iter()
            .enumerate()
            .map(|(number, server)| {
                let server = server.clone();
                tokio::spawn(async move {
                    for offset in 0..NOTES_PER_SERVER {
                        create_note(&server, number * NOTES_PER_SERVER + offset).await;
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.await.unwrap();
        }

        // Lịch chạy mỗi giờ theo đồng hồ thật (khoảng = giờ UTC). Bài vắt qua ranh giới giờ thì lịch có hai khoảng, mỗi
        // khoảng đúng một job: ghi khoảng giờ trước lượt worker đầu tiên và sau lượt cuối để biết bài trải qua mấy khoảng.
        let hour_before = hour_slot();

        // 3. Cả ba cùng chạy worker và bộ phát song song cho tới khi hết việc; giữa các lượt, lần thử lại tới hạn ngay
        //    (thay cho chờ backoff).
        let workers: Vec<_> =
            servers.iter().map(|server| Arc::new(server.modules.worker(8).unwrap())).collect();
        let dispatchers: Vec<_> =
            servers.iter().map(|server| Arc::new(server.modules.dispatcher().unwrap())).collect();
        let mut quiet_rounds = 0;
        for _ in 0..20 {
            let mut tasks = Vec::new();
            for worker in &workers {
                let worker = worker.clone();
                tasks.push(tokio::spawn(async move { worker.run_once().await.unwrap() }));
            }
            for dispatcher in &dispatchers {
                let dispatcher = dispatcher.clone();
                tasks.push(tokio::spawn(async move { dispatcher.run_once().await.unwrap() }));
            }
            let mut done = 0;
            for task in tasks {
                done += task.await.unwrap();
            }
            let database = &servers[0].database;
            execute(database, "UPDATE kernel_event_deliveries SET next_attempt_at = created_at")
                .await;
            execute(database, "UPDATE notes_jobs SET run_at = created_at").await;
            quiet_rounds = if done == 0 { quiet_rounds + 1 } else { 0 };
            if quiet_rounds == 2 {
                break;
            }
        }
        assert_eq!(quiet_rounds, 2, "the servers never ran out of work");

        // 4. Mỗi việc đúng số lần cần.
        let jobs = world.jobs.tally();
        assert_eq!(jobs.len(), NOTES, "every job ran");
        let failed_jobs = jobs.values().filter(|(_, failed)| *failed == 1).count();
        assert!(jobs.values().all(|calls| matches!(calls, (1, 0) | (1, 1))), "{jobs:?}");
        assert_eq!(failed_jobs, NOTES / 2, "every even job failed once, then ran once");
        // Lịch: mỗi khoảng giờ có đúng một job (khoá `schedule:<tên>:<khoảng>`), mỗi job chạy đúng một lần. Không vắt qua
        // ranh giới giờ thì đúng một job như trước.
        let hour_after = hour_slot();
        let keys = schedule_keys(&servers[0].database).await;
        let distinct: HashSet<&String> = keys.iter().collect();
        assert_eq!(distinct.len(), keys.len(), "one job per hour slot: {keys:?}");
        let slots = usize::try_from(hour_after - hour_before + 1).unwrap();
        assert!((1..=slots).contains(&keys.len()), "{keys:?} for {slots} hour slot(s)");
        assert_eq!(
            *world.jobs.scheduled.lock().unwrap(),
            keys.len(),
            "each scheduled job ran once"
        );

        let steady = world.steady.tally();
        assert_eq!(steady.len(), NOTES);
        assert!(steady.values().all(|calls| *calls == (1, 0)), "{steady:?}");
        let flaky = world.flaky.tally();
        assert_eq!(flaky.len(), NOTES);
        assert!(flaky.values().all(|calls| *calls == (1, 1)), "{flaky:?}");

        // 5. Không còn gì treo hay vào dead-letter.
        let database = &servers[0].database;
        let deliveries = "SELECT COUNT(*) AS n FROM kernel_event_deliveries \
                          WHERE delivered_at IS NULL OR failed_at IS NOT NULL";
        assert_eq!(count(database, deliveries).await, 0);
        assert_eq!(
            count(database, "SELECT COUNT(*) AS n FROM kernel_event_deliveries").await,
            NOTES as i64,
            "one retry row per event, for the flaky subscriber only"
        );
        for status in [JobStatus::Pending, JobStatus::Failed] {
            let left = workers[0].list("notes", status, 10).await.unwrap();
            assert!(left.is_empty(), "{status:?}: {left:?}");
        }
    })
    .await
    .unwrap();
}

/// Khoảng giờ UTC hiện tại, như worker tính cho lịch `every = 3600 s`.
fn hour_slot() -> i64 {
    autoxide_kernel::time::Timestamp::now().as_unix_seconds().div_euclid(3600)
}

/// `unique_key` của các job do lịch `notes.reindex` sinh ra.
async fn schedule_keys(database: &Database) -> Vec<String> {
    let backend = database.read().get_database_backend();
    let sql = "SELECT unique_key FROM notes_jobs WHERE unique_key LIKE 'schedule:notes.reindex:%'";
    let rows = database
        .read()
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
    rows.iter().map(|row| row.try_get::<String>("", "unique_key").unwrap()).collect()
}
