//! Thử hỏng có chủ đích (bước 71 G14), trên database gate đang chọn: mất kết nối database giữa
//! transaction, database khởi động lại / chuyển máy dự phòng (mọi kết nối bị cắt), đầy ổ đĩa, tiến trình bị giết giữa
//! job và giữa lúc giao event. Sau mỗi sự cố hệ thống tự hồi phục — không cần khởi động lại máy chủ, không ai sửa tay —
//! và không mất, không nhân đôi event hay job đã xong, không để lại dữ liệu dở.
//!
//! Chỗ hai database khác nhau được giấu sau một hàm (`cut_connections`, `fill_disk`, `free_disk`): PostgreSQL cắt kết
//! nối thật bằng `pg_terminate_backend` và báo đầy đĩa bằng đúng mã lỗi `53100 disk_full` của nó; SQLite giới hạn số
//! trang của file (`max_page_count`, lỗi `SQLITE_FULL` thật) và mô phỏng mất kết nối bằng việc tiến trình mở lại file.
//! Migration hỏng giữa chừng có ở `migration.rs`, mất khoá migration ở `migration_lock.rs`, bản sao lưu dở ở
//! `crates/app/src/e2e/faults.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, ConfigSource, DatabaseBackend, DatabaseConfig};
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription, outbox_migration,
};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, JobStatus,
    jobs_migration,
};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, Modules, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::TestDatabase;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use serde::Serialize;
use tokio::sync::Notify;
use uuid::Uuid;

const NOTE_CREATED: EventInfo = EventInfo::new("notes.note_created", "A note was created.");

#[derive(Serialize)]
struct NoteCreated {
    index: usize,
    /// Làm dòng to ra, để bài đầy đĩa của SQLite chạm trần nhanh.
    padding: String,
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

/// Bên làm việc (job hay bên nhận event), dùng chung cho mọi "máy chủ" của một bài: đếm lần bắt đầu và lần xong của
/// mỗi việc; `hang` bật thì lần bắt đầu ĐẦU TIÊN treo mãi — để bài giết tiến trình đúng lúc việc đang chạy.
#[derive(Default)]
struct Work {
    started: Mutex<HashMap<Uuid, usize>>,
    finished: Mutex<HashMap<Uuid, usize>>,
    hang: bool,
    hung: AtomicUsize,
    /// Báo khi việc treo đã bắt đầu.
    hanging: Notify,
}

impl Work {
    fn hanging() -> Arc<Self> {
        Arc::new(Work { hang: true, ..Work::default() })
    }

    async fn run(&self, id: Uuid) -> Result<(), Error> {
        *self.started.lock().unwrap().entry(id).or_default() += 1;
        if self.hang && self.hung.fetch_add(1, Ordering::SeqCst) == 0 {
            self.hanging.notify_one();
            std::future::pending::<()>().await;
        }
        *self.finished.lock().unwrap().entry(id).or_default() += 1;
        Ok(())
    }

    fn finished(&self) -> HashMap<Uuid, usize> {
        self.finished.lock().unwrap().clone()
    }

    fn started_total(&self) -> usize {
        self.started.lock().unwrap().values().sum()
    }
}

struct JobWork(Arc<Work>);

#[async_trait::async_trait]
impl JobHandler for JobWork {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.run(job.id).await
    }
}

struct EventWork(Arc<Work>);

#[async_trait::async_trait]
impl EventHandler for EventWork {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.run(event.id).await
    }
}

struct Notes {
    outbox: Arc<Mutex<Option<Outbox>>>,
    jobs: Arc<Work>,
}

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "")
            .migrations(|| {
                vec![
                    outbox_migration("m0001_create_events", "notes"),
                    autoxide_kernel::event::outbox_actor_migration(
                        "m0002_add_event_actor",
                        "notes",
                    ),
                    jobs_migration("m0003_create_jobs", "notes"),
                    autoxide_kernel::tenancy::migration::adopt(
                        "m0004_tenancy",
                        vec![
                            autoxide_kernel::event::tenant_table("notes"),
                            autoxide_kernel::job::tenant_table("notes"),
                        ],
                    ),
                    autoxide_kernel::event::outbox_access_migration("k0001_event_access", "notes"),
                ]
            })
            .events([NOTE_CREATED])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.outbox.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        context.job(JobRegistration::new("notes.index", Arc::new(JobWork(self.jobs.clone()))))?;
        Ok(())
    }
}

struct Listener(Arc<Work>);

impl Module for Listener {
    fn manifest(&self) -> Manifest {
        Manifest::new("listener", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new(
            "notes.note_created",
            Arc::new(EventWork(self.0.clone())),
        ))?;
        Ok(())
    }
}

/// Một "máy chủ": pool kết nối, bộ module, worker và bộ phát riêng.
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

/// Khởi động một máy chủ (migrate nếu còn thiếu) với các bên làm việc đã cho.
async fn boot(url: &str, jobs: &Arc<Work>, events: &Arc<Work>) -> Server {
    let database = Database::connect(&config_for(url)).await.unwrap();
    let slot = Arc::new(Mutex::new(None));
    let mut modules = Modules::new(vec![
        Box::new(Notes { outbox: slot.clone(), jobs: jobs.clone() }),
        Box::new(Listener(events.clone())),
    ])
    .unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Server { database, modules, outbox }
}

/// Ghi chép thứ `index` trong `transaction`: event và job, chưa commit.
async fn write_note(
    server: &Server,
    transaction: &DatabaseTransaction,
    index: usize,
    padding: usize,
) -> Result<(), Error> {
    let tenant = TenantContext::default_on(server.database.clone());
    let event = NoteCreated { index, padding: "x".repeat(padding) };
    server
        .outbox
        .record(
            &autoxide_kernel::db::executor_for_tests(transaction),
            &tenant,
            Actor::system(),
            None,
            &event,
        )
        .await?;
    JobQueue::new("notes")
        .enqueue(
            &autoxide_kernel::db::executor_for_tests(transaction),
            &tenant,
            &IndexNote { index },
            EnqueueOptions::default(),
        )
        .await?;
    Ok(())
}

/// Ghi chép thứ `index` trọn một transaction; lỗi ở bất kỳ bước nào trả lỗi (không panic).
async fn create_note(server: &Server, index: usize, padding: usize) -> Result<(), Error> {
    let transaction = server.database.begin_write().await.map_err(Error::from)?;
    write_note(server, &transaction, index, padding).await?;
    transaction.commit().await.map_err(Error::from)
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

async fn rows(database: &Database) -> (i64, i64) {
    (
        count(database, "SELECT COUNT(*) AS n FROM notes_events").await,
        count(database, "SELECT COUNT(*) AS n FROM notes_jobs").await,
    )
}

/// Chạy worker và bộ phát của các máy chủ như vòng lặp thật: lỗi của một lượt (kết nối vừa chết) chỉ bị bỏ qua, lượt
/// sau thử lại. Dừng khi hai lượt liền chạy không lỗi và không còn việc; quá 20 lượt là hỏng.
async fn drain(servers: &[&Server]) {
    let mut quiet = 0;
    for _ in 0..20 {
        let (mut done, mut failed) = (0, false);
        for server in servers {
            let worked = server.modules.worker(8).unwrap().run_once().await;
            let delivered = server.modules.dispatcher().unwrap().run_once().await;
            for outcome in [worked, delivered] {
                match outcome {
                    Ok(count) => done += count,
                    Err(_) => failed = true,
                }
            }
        }
        // Chỉ lượt chạy TRỌN không lỗi mà không còn việc mới tính là yên: lượt lỗi (kết nối vừa chết) chưa nói gì về
        // việc còn lại.
        quiet = if done == 0 && !failed { quiet + 1 } else { 0 };
        if quiet == 2 {
            return;
        }
    }
    panic!("the servers never ran out of work");
}

/// Đúng `expected` việc, mỗi việc xong đúng một lần.
fn once_each(work: &Work, expected: usize) {
    let finished = work.finished();
    assert_eq!(finished.len(), expected, "{finished:?}");
    assert!(finished.values().all(|count| *count == 1), "{finished:?}");
}

/// Không còn job chờ, đang chạy hay hỏng, không còn event chưa giao.
async fn nothing_left(server: &Server) {
    let worker = server.modules.worker(1).unwrap();
    for status in [JobStatus::Pending, JobStatus::Failed] {
        let left = worker.list("notes", status, 10).await.unwrap();
        assert!(left.is_empty(), "{status:?}: {left:?}");
    }
    let undelivered = "SELECT COUNT(*) AS n FROM notes_events WHERE delivered_at IS NULL";
    assert_eq!(count(&server.database, undelivered).await, 0);
    let retries = "SELECT COUNT(*) AS n FROM kernel_event_deliveries WHERE delivered_at IS NULL";
    assert_eq!(count(&server.database, retries).await, 0);
}

/// Cắt mọi kết nối của máy chủ tới database, như database khởi động lại hay chuyển máy dự phòng. PostgreSQL: cắt thật
/// từ một kết nối quản trị (máy chủ không được báo trước). SQLite không có máy chủ database để khởi động lại: tương đương
/// là tiến trình mất file rồi mở lại, nên trả về một máy chủ mới trên cùng file.
async fn cut_connections(
    test: &TestDatabase,
    server: Server,
    jobs: &Arc<Work>,
    events: &Arc<Work>,
) -> Server {
    match server.database.backend() {
        DatabaseBackend::Postgres => {
            let admin_pool = test.connect().await.unwrap();
            let admin = admin_pool.write().clone();
            let sql = "SELECT COUNT(pg_terminate_backend(pid)) AS n FROM pg_stat_activity \
                       WHERE datname = current_database() AND pid <> pg_backend_pid()";
            let backend = admin.get_database_backend();
            let row = admin
                .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
                .await
                .unwrap();
            let cut: i64 = row.unwrap().try_get("", "n").unwrap();
            assert!(cut > 0, "the server had connections to cut");
            admin_pool.close().await.unwrap();
            server
        }
        DatabaseBackend::Sqlite => {
            drop(server);
            boot(test.url(), jobs, events).await
        }
    }
}

/// Đầy ổ đĩa: lệnh ghi mới bị database từ chối bằng lỗi đầy đĩa của chính nó.
async fn fill_disk(database: &Database) {
    match database.backend() {
        DatabaseBackend::Postgres => {
            // Không làm đầy đĩa thật của máy CI; trigger trả đúng mã lỗi PostgreSQL trả khi hết chỗ (53100).
            execute(
                database,
                "CREATE FUNCTION notes_disk_full() RETURNS trigger LANGUAGE plpgsql AS $$ \
                 BEGIN RAISE EXCEPTION 'could not extend file: No space left on device' \
                 USING ERRCODE = 'disk_full'; END $$",
            )
            .await;
            for table in ["notes_events", "notes_jobs"] {
                execute(
                    database,
                    &format!(
                        "CREATE TRIGGER {table}_disk_full BEFORE INSERT ON {table} \
                         FOR EACH ROW EXECUTE FUNCTION notes_disk_full()"
                    ),
                )
                .await;
            }
        }
        DatabaseBackend::Sqlite => {
            // SQLite có đúng một kết nối ghi (cấu hình của kernel): trần số trang đặt trên nó là trần của file.
            let pages = count(database, "SELECT page_count AS n FROM pragma_page_count()").await;
            execute(database, &format!("PRAGMA max_page_count = {pages}")).await;
        }
    }
}

async fn free_disk(database: &Database) {
    match database.backend() {
        DatabaseBackend::Postgres => {
            execute(database, "DROP FUNCTION notes_disk_full() CASCADE").await;
        }
        DatabaseBackend::Sqlite => {
            execute(database, "PRAGMA max_page_count = 1073741823").await;
        }
    }
}

/// Mất kết nối giữa transaction (event và job đã ghi, chưa commit): không gì trong transaction đó còn lại, máy chủ tự
/// lấy kết nối mới cho lệnh sau, việc ghi sau đó chạy đúng một lần.
#[tokio::test]
async fn mat_ket_noi_giua_transaction_khong_de_lai_du_lieu_do() {
    TestDatabase::run(async |test| {
        let (jobs, events) = (Arc::new(Work::default()), Arc::new(Work::default()));
        let mut server = boot(test.url(), &jobs, &events).await;
        create_note(&server, 0, 0).await.unwrap();

        let transaction = server.database.begin_write().await.unwrap();
        write_note(&server, &transaction, 1, 0).await.unwrap();
        match server.database.backend() {
            DatabaseBackend::Postgres => {
                // Cắt đúng kết nối đang giữ transaction.
                let backend = transaction.get_database_backend();
                let pid = transaction
                    .query_one_raw(autoxide_kernel::database::statement(
                        backend,
                        "SELECT pg_backend_pid() AS pid",
                        [],
                    ))
                    .await
                    .unwrap()
                    .unwrap()
                    .try_get::<i32>("", "pid")
                    .unwrap();
                let admin_pool = test.connect().await.unwrap();
                let admin = admin_pool.write().clone();
                let backend = admin.get_database_backend();
                let sql = format!("SELECT pg_terminate_backend({pid})");
                admin
                    .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
                    .await
                    .unwrap();
                admin_pool.close().await.unwrap();
                assert!(transaction.commit().await.is_err(), "the commit cannot succeed");
            }
            DatabaseBackend::Sqlite => {
                // Tiến trình chết giữa transaction: transaction không bao giờ commit, file được mở lại.
                drop(transaction);
                drop(server);
                server = boot(test.url(), &jobs, &events).await;
            }
        }

        assert_eq!(rows(&server.database).await, (1, 1), "nothing of the cut transaction is left");
        create_note(&server, 2, 0).await.unwrap();
        assert_eq!(rows(&server.database).await, (2, 2));
        drain(&[&server]).await;
        once_each(&jobs, 2);
        once_each(&events, 2);
        nothing_left(&server).await;
    })
    .await
    .unwrap();
}

/// Database khởi động lại / chuyển máy dự phòng khi còn việc nền chờ: mọi kết nối của máy chủ bị cắt; worker và bộ
/// phát tự nối lại ở lượt sau và làm hết, mỗi việc đúng một lần.
#[tokio::test]
async fn database_khoi_dong_lai_thi_tu_noi_lai_khong_mat_viec() {
    TestDatabase::run(async |test| {
        let (jobs, events) = (Arc::new(Work::default()), Arc::new(Work::default()));
        let server = boot(test.url(), &jobs, &events).await;
        for index in 0..10 {
            create_note(&server, index, 0).await.unwrap();
        }

        let server = cut_connections(test, server, &jobs, &events).await;
        drain(&[&server]).await;
        // Máy chủ nhận request ghi tiếp được, không phải khởi động lại.
        create_note(&server, 10, 0).await.unwrap();
        drain(&[&server]).await;

        once_each(&jobs, 11);
        once_each(&events, 11);
        nothing_left(&server).await;
    })
    .await
    .unwrap();
}

/// Đầy ổ đĩa: lệnh ghi trả lỗi (không panic, không treo), không để lại event thiếu job hay ngược lại; việc đã ghi
/// trước đó vẫn chạy; giải phóng chỗ thì ghi lại được ngay, không phải khởi động lại.
#[tokio::test]
async fn day_o_dia_thi_tu_choi_ghi_roi_hoi_phuc() {
    TestDatabase::run(async |test| {
        let (jobs, events) = (Arc::new(Work::default()), Arc::new(Work::default()));
        let server = boot(test.url(), &jobs, &events).await;
        create_note(&server, 0, 0).await.unwrap();

        fill_disk(&server.database).await;
        // Dòng to (64 KiB): SQLite phải xin trang mới, chạm trần.
        let mut refused = 0;
        for index in 1..4 {
            if create_note(&server, index, 64 * 1024).await.is_err() {
                refused += 1;
            }
        }
        assert_eq!(refused, 3, "every write is refused while the disk is full");
        assert_eq!(rows(&server.database).await, (1, 1), "no half-written note");

        free_disk(&server.database).await;
        create_note(&server, 4, 64 * 1024).await.unwrap();
        drain(&[&server]).await;
        once_each(&jobs, 2);
        once_each(&events, 2);
        nothing_left(&server).await;
    })
    .await
    .unwrap();
}

/// Tiến trình bị giết giữa lúc chạy job và giữa lúc giao event: hết hạn giữ thì máy chủ khác làm lại. Việc dở được
/// làm lại từ đầu (có thể bắt đầu hai lần — bên nhận phải chịu được) nhưng XONG đúng một lần; không gì mất,
/// không gì vào dead-letter.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tien_trinh_chet_giua_viec_nen_thi_may_khac_lam_lai() {
    TestDatabase::run(async |test| {
        let (jobs, events) = (Work::hanging(), Work::hanging());
        let first = boot(test.url(), &jobs, &events).await;
        for index in 0..5 {
            create_note(&first, index, 0).await.unwrap();
        }

        // Máy chủ đầu nhận việc rồi chết khi việc đầu tiên đang chạy (task bị huỷ = tiến trình bị giết: không ghi được
        // gì thêm, kết nối bị bỏ).
        let worker = first.modules.worker(1).unwrap();
        let running = tokio::spawn(async move { worker.run_once().await });
        tokio::time::timeout(Duration::from_secs(30), jobs.hanging.notified()).await.unwrap();
        running.abort();
        let dispatcher = first.modules.dispatcher().unwrap();
        let delivering = tokio::spawn(async move { dispatcher.run_once().await });
        tokio::time::timeout(Duration::from_secs(30), events.hanging.notified()).await.unwrap();
        delivering.abort();
        let database = first.database.clone();
        drop(first);

        // Hạn giữ hết (thay cho chờ đủ thời gian giữ).
        execute(
            &database,
            "UPDATE notes_jobs SET claimed_until = created_at WHERE completed_at IS NULL",
        )
        .await;
        execute(&database, "UPDATE notes_events SET claimed_until = occurred_at").await;

        let second = boot(test.url(), &jobs, &events).await;
        drain(&[&second]).await;
        once_each(&jobs, 5);
        once_each(&events, 5);
        assert!(jobs.started_total() > 5, "the interrupted job was started again");
        assert!(events.started_total() > 5, "the interrupted delivery was started again");
        nothing_left(&second).await;
    })
    .await
    .unwrap();
}

/// Tiến trình bị giết giữa lúc migrate (huỷ ở nhiều thời điểm khác nhau): lần chạy sau làm tiếp và xong, không migration
/// nào chạy hai lần hay bị bỏ.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migration_bi_ngat_giua_chung_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let (jobs, events) = (Arc::new(Work::default()), Arc::new(Work::default()));
        let modules = || {
            Modules::new(vec![
                Box::new(Notes { outbox: Arc::new(Mutex::new(None)), jobs: jobs.clone() })
                    as Box<dyn Module>,
                Box::new(Listener(events.clone())),
            ])
            .unwrap()
        };
        for delay_ms in [0, 2, 5, 10, 20] {
            let database = Database::connect(&config_for(test.url())).await.unwrap();
            let migrator = modules().migrator().unwrap();
            let run =
                tokio::spawn(async move { migrator.up(&database).await.map(|done| done.len()) });
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            run.abort();
            let _ = run.await;
        }
        let database = Database::connect(&config_for(test.url())).await.unwrap();
        let migrator = modules().migrator().unwrap();
        migrator.up(&database).await.unwrap();
        assert!(migrator.pending(&database).await.unwrap().is_empty());
        let server = boot(test.url(), &jobs, &events).await;
        create_note(&server, 0, 0).await.unwrap();
        drain(&[&server]).await;
        once_each(&jobs, 1);
        once_each(&events, 1);
    })
    .await
    .unwrap();
}
