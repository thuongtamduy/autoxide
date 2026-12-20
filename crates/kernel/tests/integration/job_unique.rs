//! Khoá chống trùng của job, lịch chu kỳ dài và hạn lưu của job đã hết, trên database gate đang chọn:
//! - `unique_while_pending`: khoá chỉ giữ khi job còn chờ / đang chạy; job đã xong hay vào dead-letter thì đưa vào lại
//!   được (trước đây khoá giữ 7 ngày sau khi xong: media không tạo lại được biến thể ảnh);
//! - `unique_key` mặc định vẫn chặn cả khi job đã xong (việc chỉ làm một lần);
//! - `unique_aliases`: khoá cũ (vd HMAC theo khoá gốc trước khi xoay) chặn như khoá chính, chỉ khoá chính được ghi;
//! - khoá dài hơn cột (200 ký tự) báo cùng một lỗi trên hai database;
//! - lịch chu kỳ dài hơn hạn lưu job xong (7 ngày) không chạy hai lần trong một chu kỳ khi worker khởi động lại;
//! - job trong dead-letter quá hạn lưu bị dọn.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, JobStatus, Schedule,
};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct Render {
    to: String,
}

impl Job for Render {
    const KIND: &'static str = "reports.send";
}

#[derive(Default)]
struct Recorder {
    runs: Mutex<Vec<String>>,
    fail: AtomicBool,
}

#[async_trait::async_trait]
impl JobHandler for Recorder {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let to = job.payload["to"].as_str().unwrap_or("schedule").to_owned();
        self.runs.lock().unwrap().push(to);
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::internal("the renderer is down"));
        }
        Ok(())
    }
}

struct Reports {
    recorder: Arc<Recorder>,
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
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "reports",
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                )]
            })
            .schedules(self.schedules.clone())
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.job(JobRegistration::new("reports.send", self.recorder.clone()))?;
        Ok(())
    }
}

async fn setup(
    test: &TestDatabase,
    schedules: Vec<Schedule>,
) -> (Database, Modules, Arc<Recorder>) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let recorder = Arc::new(Recorder::default());
    let module = Reports { recorder: recorder.clone(), schedules };
    let mut modules = Modules::new(vec![Box::new(module)]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    (database, modules, recorder)
}

async fn try_enqueue(
    database: &Database,
    to: &str,
    options: EnqueueOptions,
) -> Result<Option<Uuid>, Error> {
    let tenant = TenantContext::default_on(database.clone());
    let write_tx = tenant.db().begin_write().await.unwrap();
    let id = JobQueue::new("reports")
        .enqueue(&write_tx, &tenant, &Render { to: to.to_owned() }, options)
        .await?;
    write_tx.commit().await.unwrap();
    Ok(id)
}

async fn enqueue(database: &Database, to: &str, options: EnqueueOptions) -> Option<Uuid> {
    try_enqueue(database, to, options).await.unwrap()
}

/// Đặt cột thời gian `column` của mọi job về `ago` trước bây giờ (thời gian trôi qua).
async fn age(database: &Database, column: &str, ago: SignedDuration) {
    let update = Query::update()
        .table(Alias::new("reports_jobs"))
        .value(Alias::new(column), Timestamp::now() - ago)
        .and_where(Expr::col(Alias::new(column)).is_not_null())
        .to_owned();
    database.write().execute(&update).await.unwrap();
}

async fn rows(database: &Database) -> usize {
    let select =
        Query::select().column(Alias::new("id")).from(Alias::new("reports_jobs")).to_owned();
    database.read().query_all(&select).await.unwrap().len()
}

#[tokio::test]
async fn khoa_chi_khi_cho_dua_vao_lai_duoc_sau_khi_xong() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let key = || EnqueueOptions::default().unique_while_pending("avif:1:1");

        let first = enqueue(&database, "first", key()).await.unwrap();
        // Còn chờ: không thêm.
        assert_eq!(enqueue(&database, "again", key()).await, None);
        let worker = modules.worker(4).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);

        // Đã xong: đưa vào lại được, id mới, chạy lại từ đầu.
        let second = enqueue(&database, "second", key()).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(enqueue(&database, "third", key()).await, None);
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(*recorder.runs.lock().unwrap(), ["first", "second"]);
        let done = worker.list("reports", JobStatus::Completed, 10).await.unwrap();
        assert_eq!(done.len(), 1, "the finished row was reused: {done:?}");
        assert_eq!((done[0].id, done[0].attempts), (second, 1));

        // Vào dead-letter: đưa vào lại cũng được.
        recorder.fail.store(true, Ordering::SeqCst);
        enqueue(&database, "fails", key().max_attempts(1)).await.unwrap();
        worker.run_once().await.unwrap();
        assert_eq!(worker.list("reports", JobStatus::Failed, 10).await.unwrap().len(), 1);
        recorder.fail.store(false, Ordering::SeqCst);
        assert!(enqueue(&database, "after_dead", key()).await.is_some());
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(recorder.runs.lock().unwrap().last().unwrap(), "after_dead");
        assert!(worker.list("reports", JobStatus::Failed, 10).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_mac_dinh_van_chan_sau_khi_xong() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let key = || EnqueueOptions::default().unique_key("mail:welcome");
        enqueue(&database, "once", key()).await.unwrap();
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(enqueue(&database, "twice", key()).await, None);
        // Khoá dùng một lần không bị dòng "chỉ khi chờ" cùng tên dựng lại thành job mới… trừ khi gọi đúng cách đó.
        assert_eq!(*recorder.runs.lock().unwrap(), ["once"]);
    })
    .await
    .unwrap();
}

/// Hai lần đưa vào cùng lúc với khoá của một job đã xong: đúng một job mới.
#[tokio::test]
async fn dua_vao_lai_dong_thoi_chi_mot_job() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let key = || EnqueueOptions::default().unique_while_pending("refresh");
        enqueue(&database, "first", key()).await.unwrap();
        let worker = modules.worker(4).unwrap();
        worker.run_once().await.unwrap();

        let tasks: Vec<_> = (0..8)
            .map(|index| {
                let database = database.clone();
                tokio::spawn(async move {
                    // Postgres: hai câu chèn cùng khoá chờ nhau rồi một câu thấy dòng đã là job chờ; SQLite có một
                    // người ghi nên lần lượt. Lỗi "database đang bận" của SQLite không phải điều đang thử: thử lại.
                    loop {
                        match try_enqueue(&database, &format!("again-{index}"), key()).await {
                            Ok(id) => return id,
                            Err(error) if error.code() == "database_busy" => {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                            Err(error) => panic!("{error:?}"),
                        }
                    }
                })
            })
            .collect();
        let mut added = 0;
        for task in tasks {
            added += usize::from(task.await.unwrap().is_some());
        }
        assert_eq!(added, 1);
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(recorder.runs.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_qua_dai_cung_mot_loi_tren_hai_database() {
    TestDatabase::run(async |test| {
        let (database, _modules, _recorder) = setup(test, Vec::new()).await;
        let long = "k".repeat(201);
        let error = try_enqueue(&database, "x", EnqueueOptions::default().unique_key(long))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("200 characters") || format!("{error:?}").contains("200")
        );
        // Đúng 200 ký tự (kể cả chữ có dấu, Postgres đếm ký tự chứ không đếm byte) thì được.
        let fits = "ệ".repeat(200);
        assert!(
            enqueue(&database, "y", EnqueueOptions::default().unique_key(fits)).await.is_some()
        );
    })
    .await
    .unwrap();
}

/// Lịch 30 ngày: job của chu kỳ đã xong hơn 7 ngày vẫn giữ khoá tới hết chu kỳ, nên worker khởi động lại (bộ nhớ
/// "chu kỳ đã đưa vào" trống) không đưa vào lần nữa.
#[tokio::test]
async fn lich_chu_ky_dai_khong_chay_hai_lan_sau_khi_don() {
    TestDatabase::run(async |test| {
        let every = Duration::from_secs(30 * 24 * 3600);
        let schedule = Schedule::new("reports.monthly", "reports.send", every);
        let (database, modules, recorder) = setup(test, vec![schedule]).await;

        assert_eq!(modules.worker(4).unwrap().run_once().await.unwrap(), 1);
        age(&database, "completed_at", SignedDuration::from_hours(8 * 24)).await;
        // Worker mới (khởi động lại): lượt dọn đầu tiên chạy ngay.
        modules.worker(4).unwrap().run_once().await.unwrap();
        // Lần khởi động lại nữa: chu kỳ này đã chạy, không chạy lại.
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(recorder.runs.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_xong_va_dead_letter_qua_han_bi_don() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        recorder.fail.store(true, Ordering::SeqCst);
        enqueue(&database, "dead", EnqueueOptions::default().max_attempts(1)).await.unwrap();
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(rows(&database).await, 1);

        // Còn trong hạn (89 ngày): giữ cho người vận hành xem.
        age(&database, "failed_at", SignedDuration::from_hours(89 * 24)).await;
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(rows(&database).await, 1);
        // Quá hạn (91 ngày): dọn.
        age(&database, "failed_at", SignedDuration::from_hours(91 * 24)).await;
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(rows(&database).await, 0);
    })
    .await
    .unwrap();
}

/// `unique_aliases`: job mang một khoá cũ (vd HMAC theo khoá gốc trước khi xoay) chặn như khoá chính — cả khi đã xong
/// với `unique_key`, chỉ khi còn chờ với `unique_while_pending`; chỉ khoá chính được ghi; khoá của khách khác không
/// chặn.
#[tokio::test]
async fn khoa_cu_van_chan_trung() {
    TestDatabase::run(async |test| {
        let (database, modules, _) = setup(test, Vec::new()).await;
        enqueue(&database, "old", EnqueueOptions::default().unique_key("mail:k:old"))
            .await
            .unwrap();
        let rotated = || {
            EnqueueOptions::default()
                .unique_key("mail:k:new")
                .unique_aliases(["mail:k:old".to_owned(), "mail:k:new".to_owned()])
        };
        assert_eq!(enqueue(&database, "again", rotated()).await, None);
        modules.worker(4).unwrap().run_once().await.unwrap();
        assert_eq!(enqueue(&database, "after", rotated()).await, None, "done still blocks");
        assert_eq!(rows(&database).await, 1);

        // Khoá cũ không có: ghi khoá chính; lần sau chính khoá đó chặn.
        let fresh = || {
            EnqueueOptions::default()
                .unique_key("mail:j:new")
                .unique_aliases(["mail:j:old".to_owned()])
        };
        assert!(enqueue(&database, "fresh", fresh()).await.is_some());
        assert_eq!(enqueue(&database, "fresh again", fresh()).await, None);
        let keys: Vec<Option<String>> = database
            .read()
            .query_all(
                &Query::select()
                    .column(Alias::new("unique_key"))
                    .from(Alias::new("reports_jobs"))
                    .to_owned(),
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get("", "unique_key").unwrap())
            .collect();
        assert!(keys.contains(&Some("mail:j:new".to_owned())), "{keys:?}");
        assert!(!keys.contains(&Some("mail:j:old".to_owned())), "{keys:?}");

        // `unique_while_pending`: khoá cũ của job đã xong không chặn; của job còn chờ thì chặn.
        let pending = || {
            EnqueueOptions::default()
                .unique_while_pending("avif:new")
                .unique_aliases(["mail:k:old".to_owned()])
        };
        assert!(enqueue(&database, "redo", pending()).await.is_some());
        enqueue(&database, "waiting", EnqueueOptions::default().unique_while_pending("avif:w:old"))
            .await
            .unwrap();
        let waiting = EnqueueOptions::default()
            .unique_while_pending("avif:w:new")
            .unique_aliases(["avif:w:old".to_owned()]);
        assert_eq!(enqueue(&database, "waiting again", waiting).await, None);

        // Bí danh dài hơn cột (200 ký tự): không khớp gì, không lỗi trên database nào.
        let long =
            EnqueueOptions::default().unique_key("mail:long:new").unique_aliases(["x".repeat(250)]);
        assert!(enqueue(&database, "long alias", long).await.is_some());

        // Khách khác: khoá cũ của khách mặc định không chặn.
        let other = TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        );
        let tx = other.db().begin_write().await.unwrap();
        let id = JobQueue::new("reports")
            .enqueue(&tx, &other, &Render { to: "other".to_owned() }, rotated())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(id.is_some());
    })
    .await
    .unwrap();
}
