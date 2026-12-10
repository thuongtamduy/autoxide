//! Giao event theo từng bên nhận, trên database gate đang chọn
//! (SQLite hoặc Postgres): một module lỗi không chặn module đăng ký sau nó; chỉ bên lỗi thử lại, có dead-letter
//! riêng; nhiều bộ phát cùng lúc không giao trùng; event đang chờ từ bản cũ vẫn được giao sau khi nâng cấp.

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::event::MAX_ATTEMPTS;
use autoxide_kernel::unstable::job::backlog::backlog;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde::Serialize;
use uuid::Uuid;

const NOTE_CREATED: EventInfo = EventInfo::new("notes.note_created", "A note was created.");

#[derive(Serialize)]
struct NoteCreated {
    title: String,
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

/// Module phát event.
struct Notes(Arc<Mutex<Option<Outbox>>>);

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
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "notes",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .events([NOTE_CREATED])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        Ok(())
    }
}

/// Bên nhận ghi lại id event nhận được. `fail`: lỗi mỗi lần; `fail_first`: lỗi lần đầu với mỗi event.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<Uuid>>,
    fail: AtomicBool,
    fail_first: bool,
    failed_once: Mutex<HashSet<Uuid>>,
}

impl Recorder {
    fn failing() -> Arc<Self> {
        Arc::new(Recorder { fail: AtomicBool::new(true), ..Recorder::default() })
    }

    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.seen.lock().unwrap().push(event.id);
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::internal("the downstream system is down"));
        }
        if self.fail_first && self.failed_once.lock().unwrap().insert(event.id) {
            return Err(Error::internal("a hiccup"));
        }
        Ok(())
    }
}

/// Module nhận mọi event của `notes`.
struct Listener {
    name: &'static str,
    recorder: Arc<Recorder>,
}

impl Module for Listener {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.name, "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new("notes.note_created", self.recorder.clone()))?;
        Ok(())
    }
}

struct Setup {
    database: Database,
    modules: Modules,
    outbox: Outbox,
}

/// Dựng `notes` + hai module nhận theo thứ tự `alpha` rồi `beta`.
async fn setup(test: &TestDatabase, alpha: Arc<Recorder>, beta: Arc<Recorder>) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let slot = Arc::new(Mutex::new(None));
    let mut modules = Modules::new(vec![
        Box::new(Notes(slot.clone())),
        Box::new(Listener { name: "alpha", recorder: alpha }),
        Box::new(Listener { name: "beta", recorder: beta }),
    ])
    .unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Setup { database, modules, outbox }
}

async fn record(setup: &Setup, title: &str) {
    let transaction = autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
    setup
        .outbox
        .record(
            &transaction,
            &TenantContext::default_on(setup.database.clone()),
            Actor::system(),
            None,
            &NoteCreated { title: title.to_owned() },
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn execute(setup: &Setup, sql: &str) {
    let backend = setup.database.write().get_database_backend();
    setup
        .database
        .write()
        .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
}

/// Cho mọi lần thử lại theo bên nhận tới hạn ngay.
async fn retries_due(setup: &Setup) {
    execute(setup, "UPDATE kernel_event_deliveries SET next_attempt_at = created_at").await;
}

/// Các dòng thử lại: (bên nhận, số lần thử, đã giao, đã vào dead-letter).
async fn retries(setup: &Setup) -> Vec<(String, i32, bool, bool)> {
    let backend = setup.database.read().get_database_backend();
    let sql = "SELECT subscriber, attempts, delivered_at, failed_at FROM kernel_event_deliveries \
               ORDER BY id";
    let rows = setup
        .database
        .read()
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.try_get("", "subscriber").unwrap(),
                row.try_get("", "attempts").unwrap(),
                row.try_get::<Option<Timestamp>>("", "delivered_at").unwrap().is_some(),
                row.try_get::<Option<Timestamp>>("", "failed_at").unwrap().is_some(),
            )
        })
        .collect()
}

async fn count(setup: &Setup, sql: &str) -> i64 {
    let backend = setup.database.read().get_database_backend();
    let row = setup
        .database
        .read()
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

/// `alpha` (đăng ký trước) lỗi: `beta` vẫn nhận ngay, đúng một lần; chỉ `alpha` thử lại, và khi hệ thống của nó
/// lành lại thì nó nhận — `beta` không bị gọi lại.
#[tokio::test]
async fn ben_truoc_loi_ben_sau_van_nhan_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (alpha, beta) = (Recorder::failing(), Arc::new(Recorder::default()));
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        record(&setup, "first").await;
        let dispatcher = setup.modules.dispatcher().unwrap();

        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!((alpha.count(), beta.count()), (1, 1));
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 1, false, false)]);
        let undelivered = "SELECT COUNT(*) AS n FROM notes_events WHERE delivered_at IS NULL";
        assert_eq!(count(&setup, undelivered).await, 0, "the fan-out is finished");
        // Tồn đọng của `notes` đếm cả lần giao còn chờ của bên nhận.
        let snapshot =
            backlog(&setup.database, "main", &[], &["notes"], Timestamp::now()).await.unwrap();
        assert_eq!(snapshot.modules[0].events_pending, 1);
        assert_eq!(snapshot.modules[0].events_dead, 0);

        // Chưa tới hạn thử lại: không ai được gọi.
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
        // Tới hạn, vẫn lỗi: chỉ `alpha` được gọi.
        retries_due(&setup).await;
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!((alpha.count(), beta.count()), (2, 1));
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 2, false, false)]);
        // Hệ thống của `alpha` lành lại.
        alpha.fail.store(false, Ordering::SeqCst);
        retries_due(&setup).await;
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!((alpha.count(), beta.count()), (3, 1));
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 2, true, false)]);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Bên lỗi mãi: riêng dòng của nó vào dead-letter sau `MAX_ATTEMPTS` lần; bên kia đã nhận từ đầu, event mới vẫn
/// tới cả hai không chờ.
#[tokio::test]
async fn dead_letter_rieng_cho_tung_ben() {
    TestDatabase::run(async |test| {
        let (alpha, beta) = (Arc::new(Recorder::default()), Recorder::failing());
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        record(&setup, "doomed").await;
        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        for _ in 2..=MAX_ATTEMPTS {
            retries_due(&setup).await;
            assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        }
        retries_due(&setup).await;
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
        assert_eq!((alpha.count(), beta.count()), (1, MAX_ATTEMPTS as usize));
        assert_eq!(retries(&setup).await, [("beta".to_owned(), MAX_ATTEMPTS, false, true)]);
        let snapshot =
            backlog(&setup.database, "main", &[], &["notes"], Timestamp::now()).await.unwrap();
        assert_eq!((snapshot.modules[0].events_pending, snapshot.modules[0].events_dead), (0, 1));

        // Event sau tới cả hai bên ngay lượt đầu.
        record(&setup, "next").await;
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!((alpha.count(), beta.count()), (2, MAX_ATTEMPTS as usize + 1));
    })
    .await
    .unwrap();
}

/// Hai bộ phát (như hai máy chủ) chia và thử lại cùng lúc: mỗi bên nhận mỗi event đúng như số lần cần — `beta`
/// đúng một lần, `alpha` (lỗi lần đầu) đúng hai lần (lần lỗi và lần thử lại).
#[tokio::test]
async fn nhieu_bo_phat_dong_thoi_moi_ben_khong_nhan_trung() {
    TestDatabase::run(async |test| {
        let alpha = Arc::new(Recorder { fail_first: true, ..Recorder::default() });
        let beta = Arc::new(Recorder::default());
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        for index in 0..30 {
            record(&setup, &format!("note-{index}")).await;
        }
        let first = setup.modules.dispatcher().unwrap();
        let second = setup.modules.dispatcher().unwrap();

        let (a, b) = tokio::join!(first.run_once(), second.run_once());
        assert_eq!(a.unwrap() + b.unwrap(), 30);
        retries_due(&setup).await;
        let (a, b) = tokio::join!(first.run_once(), second.run_once());
        assert_eq!(a.unwrap() + b.unwrap(), 30);
        let (a, b) = tokio::join!(first.run_once(), second.run_once());
        assert_eq!(a.unwrap() + b.unwrap(), 0);

        let tally = |recorder: &Recorder| {
            let mut counts: HashMap<Uuid, usize> = HashMap::new();
            for id in recorder.seen.lock().unwrap().iter() {
                *counts.entry(*id).or_default() += 1;
            }
            counts
        };
        let (alpha, beta) = (tally(&alpha), tally(&beta));
        assert_eq!((alpha.len(), beta.len()), (30, 30));
        assert!(alpha.values().all(|count| *count == 2), "{alpha:?}");
        assert!(beta.values().all(|count| *count == 1), "{beta:?}");
        let rows = retries(&setup).await;
        assert_eq!(rows.len(), 30);
        assert!(rows.iter().all(|row| row == &("alpha".to_owned(), 1, true, false)), "{rows:?}");
    })
    .await
    .unwrap();
}

/// Nâng cấp từ bản cũ: event đang chờ thử lại theo cách cũ (cả event, `attempts` > 0) được chia lại cho mọi bên —
/// không mất; event đã hỏng hẳn theo cách cũ (`failed_at`) nằm yên trong dead-letter.
#[tokio::test]
async fn nang_cap_tu_du_lieu_cu() {
    TestDatabase::run(async |test| {
        let (alpha, beta) = (Recorder::failing(), Arc::new(Recorder::default()));
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        record(&setup, "waiting").await;
        record(&setup, "dead").await;
        // Trạng thái bộ phát cũ để lại: lần đầu `alpha` lỗi nên `beta` chưa nhận; event chờ lần thử thứ 4. Event kia
        // đã quá số lần thử.
        execute(
            &setup,
            "UPDATE notes_events SET attempts = 3, last_error = 'module `alpha`: down', \
             next_attempt_at = occurred_at WHERE payload LIKE '%waiting%'",
        )
        .await;
        execute(
            &setup,
            "UPDATE notes_events SET attempts = 10, last_error = 'module `alpha`: down', \
             failed_at = occurred_at WHERE payload LIKE '%dead%'",
        )
        .await;

        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!((alpha.count(), beta.count()), (1, 1));
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 1, false, false)]);
        let dead = "SELECT COUNT(*) AS n FROM notes_events WHERE failed_at IS NOT NULL \
                    AND delivered_at IS NULL";
        assert_eq!(count(&setup, dead).await, 1);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Dọn event cũ: event còn bên phải nhận lại thì giữ (lần thử lại cần đọc nó), event đã xong thì xoá.
#[tokio::test]
async fn don_event_giu_event_con_ben_chua_nhan() {
    TestDatabase::run(async |test| {
        let alpha = Arc::new(Recorder { fail_first: true, ..Recorder::default() });
        let beta = Arc::new(Recorder::default());
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        record(&setup, "kept").await;
        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        // Event đã chia xong từ 8 ngày trước.
        let old = Timestamp::now() - SignedDuration::from_hours(24 * 8);
        let age = Query::update()
            .table(Alias::new("notes_events"))
            .value(Alias::new("delivered_at"), old)
            .and_where(Expr::col(Alias::new("delivered_at")).is_not_null())
            .to_owned();
        setup.database.write().execute(&age).await.unwrap();

        // Bộ phát mới dọn ở lượt đầu: event còn `alpha` chờ nên còn, và lần thử lại vẫn đọc được nó.
        let fresh = setup.modules.dispatcher().unwrap();
        retries_due(&setup).await;
        assert_eq!(fresh.run_once().await.unwrap(), 1);
        assert_eq!(count(&setup, "SELECT COUNT(*) AS n FROM notes_events").await, 1);
        assert_eq!((alpha.count(), beta.count()), (2, 1));
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 1, true, false)]);

        // Xong cả rồi: lần dọn sau xoá event (và dòng thử lại đã giao cũ).
        let old_retry = Query::update()
            .table(Alias::new("kernel_event_deliveries"))
            .value(Alias::new("delivered_at"), old)
            .to_owned();
        setup.database.write().execute(&old_retry).await.unwrap();
        let later = setup.modules.dispatcher().unwrap();
        assert_eq!(later.run_once().await.unwrap(), 0);
        assert_eq!(count(&setup, "SELECT COUNT(*) AS n FROM notes_events").await, 0);
        assert!(retries(&setup).await.is_empty());
    })
    .await
    .unwrap();
}

/// Lần thử lại của event do module đang tắt hay đã gỡ phát: hoãn một giờ, không tính lần thử, không vào dead-letter.
#[tokio::test]
async fn module_phat_khong_hoat_dong_thi_hoan_khong_bo() {
    TestDatabase::run(async |test| {
        let setup = setup(test, Arc::new(Recorder::default()), Arc::new(Recorder::default())).await;
        let now = Timestamp::now();
        let insert = Query::insert()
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
                    "created_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                Uuid::now_v7().into(),
                TenantContext::default_on(setup.database.clone()).id().as_uuid().into(),
                "ghost".into(),
                Uuid::now_v7().into(),
                "alpha".into(),
                2i32.into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        setup.database.write().execute(&insert).await.unwrap();

        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0, "postponed, not due again");
        assert_eq!(retries(&setup).await, [("alpha".to_owned(), 2, false, false)]);
        let later = "SELECT COUNT(*) AS n FROM kernel_event_deliveries WHERE claimed_until IS NULL";
        assert_eq!(count(&setup, later).await, 1);
    })
    .await
    .unwrap();
}

/// Đo tốc độ giao của riêng bộ phát (bên nhận không làm gì): ghi `N` event rồi đếm thời gian tới khi giao hết. Chạy tay:
/// `cargo test --release -p autoxide-kernel --test integration do_toc_do_bo_phat -- --ignored --nocapture`
/// (thêm `TEST_DATABASE_URL` cho Postgres). Số in ra: event / giây.
#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_toc_do_bo_phat() {
    const N: usize = 3000;
    TestDatabase::run(async |test| {
        let (alpha, beta) = (Arc::new(Recorder::default()), Arc::new(Recorder::default()));
        let setup = setup(test, alpha.clone(), beta.clone()).await;
        for chunk in 0..N / 100 {
            let transaction =
                autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
            for i in 0..100 {
                setup
                    .outbox
                    .record(
                        &transaction,
                        &TenantContext::default_on(setup.database.clone()),
                        Actor::system(),
                        None,
                        &NoteCreated { title: format!("{chunk}-{i}") },
                    )
                    .await
                    .unwrap();
            }
            transaction.commit().await.unwrap();
        }
        let dispatcher = setup.modules.dispatcher().unwrap();
        let started = std::time::Instant::now();
        let mut handled = 0;
        while handled < N {
            handled += dispatcher.run_once().await.unwrap();
        }
        let elapsed = started.elapsed();
        assert_eq!((alpha.count(), beta.count()), (N, N));
        println!(
            "bộ phát: {N} event trong {:.2} s = {:.0} event/giây",
            elapsed.as_secs_f64(),
            N as f64 / elapsed.as_secs_f64()
        );
    })
    .await
    .unwrap();
}
