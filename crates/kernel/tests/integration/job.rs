//! Job queue trên database gate đang chọn: SQLite dùng nhánh claim `UPDATE … RETURNING`,
//! Postgres dùng nhánh `FOR UPDATE SKIP LOCKED` — gate chạy cả hai.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::job::{ClaimRequest, claim_for};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, JobStatus, Schedule,
};
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct SendReport {
    to: String,
}

impl Job for SendReport {
    const KIND: &'static str = "reports.send";
}

/// Bộ chạy ghi lại mọi lần chạy; `fail` bật thì lỗi.
///
/// Job `held` (và móc `gave_up` của job `held-gave-up`) đứng chờ tới khi test mở `release`: test đợi theo trạng thái
/// (job đang chạy, móc đã bắt đầu), không theo đồng hồ — máy CI bận tới đâu thì trạng thái đó vẫn đứng yên cho test
/// thấy, không tự hết sau một khoảng thời gian cố định.
#[derive(Default)]
struct Recorder {
    runs: Mutex<Vec<JobContext>>,
    /// Mỗi lần móc `gave_up` chạy: (job, lỗi hàng đợi đã ghi).
    gave_up: Mutex<Vec<(Uuid, String)>>,
    /// Job `held` đã bắt đầu chạy (đang đứng chờ `release`).
    held_started: AtomicBool,
    /// Móc `gave_up` của job `held-gave-up` đã bắt đầu (đang đứng chờ `release`).
    gave_up_started: AtomicBool,
    /// Mở cho job `held` và móc `gave_up` của `held-gave-up` chạy tiếp.
    release: AtomicBool,
    fail: AtomicBool,
}

impl Recorder {
    /// Đứng chờ tới khi test mở `release` (hay worker cắt ngang task).
    async fn wait_for_release(&self) {
        while !self.release.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}

#[async_trait::async_trait]
impl JobHandler for Recorder {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        match job.payload["to"].as_str() {
            Some("held") => {
                self.held_started.store(true, Ordering::SeqCst);
                self.wait_for_release().await;
            }
            Some("panic") => panic!("the handler has a bug"),
            _ => {}
        }
        self.runs.lock().unwrap().push(job.clone());
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::internal("the mail server is down"));
        }
        Ok(())
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        if job.payload["to"] == "held-gave-up" {
            self.gave_up_started.store(true, Ordering::SeqCst);
            self.wait_for_release().await;
        }
        self.gave_up.lock().unwrap().push((job.id, error.to_owned()));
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

async fn enqueue(database: &Database, to: &str, options: EnqueueOptions) -> Option<Uuid> {
    let queue = JobQueue::new("reports");
    let tenant = TenantContext::default_on(database.clone());
    let write_tx = tenant.db().begin_write().await.unwrap();
    let id = queue
        .enqueue(&write_tx, &tenant, &SendReport { to: to.to_owned() }, options)
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    id
}

/// Cho thời gian trôi qua: mọi job hẹn giờ tới hạn ngay.
async fn time_passes(database: &Database) {
    let backend = database.write().get_database_backend();
    let sql = "UPDATE reports_jobs SET run_at = created_at";
    database
        .write()
        .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
}

#[tokio::test]
async fn job_trong_transaction_bi_huy_thi_khong_ton_tai() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let queue = JobQueue::new("reports");

        let transaction = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let draft = SendReport { to: "draft".to_owned() };
        queue
            .enqueue(
                &transaction,
                &TenantContext::default_on(database.clone()),
                &draft,
                EnqueueOptions::default(),
            )
            .await
            .unwrap();
        transaction.rollback().await.unwrap();
        enqueue(&database, "ada", EnqueueOptions::default()).await;

        let worker = modules.worker(4).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(worker.run_once().await.unwrap(), 0);

        let runs = recorder.runs.lock().unwrap().clone();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].kind, "reports.send");
        assert_eq!(runs[0].payload, serde_json::json!({"to": "ada"}));
        assert_eq!(runs[0].attempt, 1);
        let done = worker.list("reports", JobStatus::Completed, 10).await.unwrap();
        assert_eq!(done.len(), 1);
        // Job xong thì dữ liệu của nó bị xoá (có thể chứa token).
        let backend = database.read().get_database_backend();
        let sql = "SELECT payload FROM reports_jobs";
        let row =
            database.read().query_one_raw(autoxide_kernel::database::statement(backend, sql, []));
        let payload: String = row.await.unwrap().unwrap().try_get("", "payload").unwrap();
        assert_eq!(payload, "null");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hen_gio_va_chong_trung() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let later = Timestamp::now() + SignedDuration::from_hours(1);
        enqueue(&database, "later", EnqueueOptions::default().run_at(later)).await;
        let unique = || EnqueueOptions::default().unique_key("daily");

        assert!(enqueue(&database, "once", unique()).await.is_some());
        assert!(enqueue(&database, "twice", unique()).await.is_none());

        let worker = modules.worker(4).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(recorder.runs.lock().unwrap()[0].payload["to"], "once");
    })
    .await
    .unwrap();
}

/// Job trùng `unique_key` GIỮA một transaction: các lệnh sau vẫn chạy và commit giữ mọi thứ.
/// Trước đây Postgres hỏng cả transaction sau lệnh chèn lỗi.
#[tokio::test]
async fn trung_khoa_giua_transaction_khong_hong_transaction() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let queue = JobQueue::new("reports");
        let unique = |key: &str| EnqueueOptions::default().unique_key(key);
        enqueue(&database, "first", unique("a")).await;

        let transaction = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let again = SendReport { to: "again".to_owned() };
        assert!(
            queue
                .enqueue(
                    &transaction,
                    &TenantContext::default_on(database.clone()),
                    &again,
                    unique("a")
                )
                .await
                .unwrap()
                .is_none()
        );
        let next = SendReport { to: "next".to_owned() };
        assert!(
            queue
                .enqueue(
                    &transaction,
                    &TenantContext::default_on(database.clone()),
                    &next,
                    unique("b")
                )
                .await
                .unwrap()
                .is_some()
        );
        transaction.commit().await.unwrap();

        let worker = modules.worker(4).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 2);
        let mut sent: Vec<String> = recorder
            .runs
            .lock()
            .unwrap()
            .iter()
            .map(|run| run.payload["to"].as_str().unwrap().to_owned())
            .collect();
        sent.sort();
        assert_eq!(sent, ["first", "next"]);
    })
    .await
    .unwrap();
}

/// Nhiều worker (như nhiều tiến trình) claim cùng lúc: mỗi job chạy đúng một lần.
#[tokio::test]
async fn nhieu_worker_dong_thoi_khong_chay_trung() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        for index in 0..40 {
            enqueue(&database, &format!("user-{index}"), EnqueueOptions::default()).await;
        }

        let workers: Vec<_> = (0..3).map(|_| modules.worker(50).unwrap()).collect();
        let (a, b, c) =
            tokio::join!(workers[0].run_once(), workers[1].run_once(), workers[2].run_once());

        assert_eq!(a.unwrap() + b.unwrap() + c.unwrap(), 40);
        let mut counts: HashMap<Uuid, usize> = HashMap::new();
        for run in recorder.runs.lock().unwrap().iter() {
            *counts.entry(run.id).or_default() += 1;
        }
        assert_eq!(counts.len(), 40);
        assert!(counts.values().all(|count| *count == 1), "{counts:?}");
    })
    .await
    .unwrap();
}

/// Gọi thẳng cách claim của database đang chọn từ nhiều task: các tập job không giao nhau.
#[tokio::test]
async fn claim_dong_thoi_tra_ve_cac_tap_roi_nhau() {
    TestDatabase::run(async |test| {
        let (database, _modules, _) = setup(test, Vec::new()).await;
        for index in 0..30 {
            enqueue(&database, &format!("user-{index}"), EnqueueOptions::default()).await;
        }
        let claim: Arc<dyn autoxide_kernel::host::job::Claim> =
            Arc::from(claim_for(database.backend()));

        let tasks: Vec<_> = (0..5)
            .map(|worker| {
                let (claim, database) = (claim.clone(), database.clone());
                tokio::spawn(async move {
                    let now = Timestamp::now();
                    let until = now + SignedDuration::from_mins(5);
                    let name = format!("w{worker}");
                    claim
                        .claim(&database, &ClaimRequest::new("reports_jobs", &name, now, until, 10))
                        .await
                        .unwrap()
                })
            })
            .collect();
        let mut seen = Vec::new();
        for task in tasks {
            seen.extend(task.await.unwrap().into_iter().map(|job| job.id));
        }

        let unique: std::collections::BTreeSet<Uuid> = seen.iter().copied().collect();
        assert_eq!(unique.len(), seen.len(), "a job was claimed twice");
        assert_eq!(seen.len(), 30);
    })
    .await
    .unwrap();
}

// Nhiều worker claim lặp lại tới khi hết job: mỗi lần claim không bao giờ trả quá `limit` job (Postgres: CTE
// `MATERIALIZED` chỉ chọn một lần), không job nào bị claim hai lần, và mọi job đều được claim.
#[tokio::test]
async fn claim_dong_thoi_khong_vuot_limit() {
    TestDatabase::run(async |test| {
        let (database, _modules, _) = setup(test, Vec::new()).await;
        for index in 0..60 {
            enqueue(&database, &format!("user-{index}"), EnqueueOptions::default()).await;
        }
        let claim: Arc<dyn autoxide_kernel::host::job::Claim> =
            Arc::from(claim_for(database.backend()));
        const LIMIT: u64 = 3;

        let tasks: Vec<_> = (0..8)
            .map(|worker| {
                let (claim, database) = (claim.clone(), database.clone());
                tokio::spawn(async move {
                    let name = format!("w{worker}");
                    let mut claimed = Vec::new();
                    loop {
                        let now = Timestamp::now();
                        let until = now + SignedDuration::from_mins(5);
                        let request = ClaimRequest::new("reports_jobs", &name, now, until, LIMIT);
                        let jobs = claim.claim(&database, &request).await.unwrap();
                        assert!(jobs.len() as u64 <= LIMIT, "one claim took {} jobs", jobs.len());
                        if jobs.is_empty() {
                            return claimed;
                        }
                        claimed.extend(jobs.into_iter().map(|job| job.id));
                    }
                })
            })
            .collect();
        let mut seen = Vec::new();
        for task in tasks {
            seen.extend(task.await.unwrap());
        }

        let unique: std::collections::BTreeSet<Uuid> = seen.iter().copied().collect();
        assert_eq!(unique.len(), seen.len(), "a job was claimed twice");
        assert_eq!(seen.len(), 60);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_thi_thu_lai_roi_vao_dead_letter_queue_va_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        recorder.fail.store(true, Ordering::SeqCst);
        let options = EnqueueOptions::default().max_attempts(3);
        let id = enqueue(&database, "ada", options).await.unwrap();
        let worker = modules.worker(4).unwrap();

        for attempt in 1..=3 {
            assert_eq!(worker.run_once().await.unwrap(), 1, "attempt {attempt}");
            // Lần sau được hẹn theo backoff: chưa tới giờ thì không chạy.
            assert_eq!(worker.run_once().await.unwrap(), 0);
            // Móc `gave_up` chỉ chạy ở lần thử cuối, không phải mỗi lần lỗi.
            assert_eq!(recorder.gave_up.lock().unwrap().len(), usize::from(attempt == 3));
            time_passes(&database).await;
        }
        assert_eq!(worker.run_once().await.unwrap(), 0);
        // Đúng một lần, kèm lỗi hàng đợi đã ghi; chạy tiếp các vòng sau không chạy lại móc.
        {
            let hooks = recorder.gave_up.lock().unwrap();
            assert_eq!(hooks.len(), 1);
            assert_eq!(hooks[0].0, id);
            assert!(hooks[0].1.contains("the mail server is down"), "{}", hooks[0].1);
        }

        let failed = worker.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!((failed[0].id, failed[0].attempts), (id, 3));
        assert!(failed[0].last_error.as_deref().unwrap().contains("the mail server is down"));
        let attempts: Vec<i32> =
            recorder.runs.lock().unwrap().iter().map(|run| run.attempt).collect();
        assert_eq!(attempts, [1, 2, 3]);

        // Sửa xong nguyên nhân, người vận hành chạy lại job từ dead-letter queue.
        recorder.fail.store(false, Ordering::SeqCst);
        worker.retry("reports", id).await.unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert!(worker.list("reports", JobStatus::Failed, 10).await.unwrap().is_empty());
        assert_eq!(recorder.gave_up.lock().unwrap().len(), 1, "a retry that succeeds ends nothing");
        let missing = worker.retry("reports", id).await.unwrap_err();
        assert_eq!(missing.code(), "job_not_found");
        assert_eq!(worker.retry("nope", id).await.unwrap_err().code(), "job_module_not_found");
    })
    .await
    .unwrap();
}

/// Job chạy thành công (kể cả sau vài lần lỗi): móc `gave_up` không bao giờ chạy.
#[tokio::test]
async fn gave_up_khong_chay_khi_job_thanh_cong() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let worker = modules.worker(4).unwrap();
        enqueue(&database, "ada", EnqueueOptions::default().max_attempts(3)).await.unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert!(recorder.gave_up.lock().unwrap().is_empty());

        // Lỗi một lần rồi thành công ở lần thử sau: vẫn không có `gave_up`.
        recorder.fail.store(true, Ordering::SeqCst);
        enqueue(&database, "bob", EnqueueOptions::default().max_attempts(3)).await.unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        recorder.fail.store(false, Ordering::SeqCst);
        time_passes(&database).await;
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert!(worker.list("reports", JobStatus::Failed, 10).await.unwrap().is_empty());
        assert!(recorder.gave_up.lock().unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Hai worker cùng tới hạn một lịch: chỉ một job cho khoảng đó.
#[tokio::test]
async fn lich_dinh_ky_khong_sinh_trung() {
    TestDatabase::run(async |test| {
        let schedule = Schedule::new("reports.hourly", "reports.send", Duration::from_secs(3600));
        let (_database, modules, recorder) = setup(test, vec![schedule]).await;
        let first = modules.worker(4).unwrap();
        let second = modules.worker(4).unwrap();
        super::tenancy_jobs::clear_of_schedule_boundary().await;

        let (a, b) = tokio::join!(first.run_once(), second.run_once());
        a.unwrap();
        b.unwrap();
        first.run_once().await.unwrap();

        assert_eq!(recorder.runs.lock().unwrap().len(), 1);
        let pending = first.list("reports", JobStatus::Pending, 10).await.unwrap();
        assert!(pending.is_empty(), "{pending:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_bao_sai_bi_tu_choi_luc_khoi_dong() {
    TestDatabase::run(async |test| {
        let wrong = Schedule::new("reports.hourly", "reports.missing", Duration::from_secs(60));
        let (_database, modules, _) = setup(test, vec![wrong]).await;

        let error = modules.worker(4).err().unwrap().to_string();

        assert!(error.contains("runs job kind `reports.missing`, which has no handler"), "{error}");
    })
    .await
    .unwrap();
}

/// Hạn chờ một trạng thái test đang đợi. Chỉ chặn treo vô hạn khi có lỗi thật: test đợi theo trạng thái (job đứng chờ
/// `release`), nên hạn này không quyết đúng sai — đặt rộng để máy CI bận (test khác chạy hơn 60 giây) không làm đỏ oan.
const WAIT: Duration = Duration::from_secs(60);

/// Đợi tới khi `ready` trả `true`; quá [`WAIT`] thì báo `what`.
async fn wait_until(what: &str, ready: impl AsyncFn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ready().await {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Worker chạy liên tục: job chậm chỉ giữ chỗ của chính nó, job khác được nhận ngay khi có chỗ
/// — không chờ cả lượt xong.
#[tokio::test]
async fn job_cham_khong_giu_cac_job_khac() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        enqueue(&database, "held", EnqueueOptions::default()).await;
        for name in ["a", "b", "c"] {
            enqueue(&database, name, EnqueueOptions::default()).await;
        }
        let worker = modules.worker(2).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(worker.run(
            async move {
                let _ = stopped.await;
            },
            std::future::pending(),
        ));
        // Ba job nhanh xong trong khi job `held` còn giữ một chỗ (nó chỉ xong khi test mở `release`): worker chờ cả
        // lượt thì ba job nhanh kẹt mãi.
        wait_until("quick jobs are stuck behind the held job", async || {
            recorder.runs.lock().unwrap().len() == 3
        })
        .await;
        assert!(recorder.held_started.load(Ordering::SeqCst));
        assert!(recorder.runs.lock().unwrap().iter().all(|run| run.payload["to"] != "held"));
        // Dừng: chờ job đang chạy xong.
        recorder.release.store(true, Ordering::SeqCst);
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(recorder.runs.lock().unwrap().len(), 4);
    })
    .await
    .unwrap();
}

/// Chạy một worker tới khi nó đang chạy job (`ready` trả `true`), rồi dừng mà không chờ được (tắt máy quá hạn): job
/// đang chạy bị cắt ngang. Job `held` đứng chờ tới khi test mở `release`, nên `ready` thấy trạng thái "đang chạy" dù
/// mỗi lượt kiểm chậm tới đâu (job tự xong sau một khoảng cố định thì máy bận có thể bỏ lỡ nó).
async fn run_then_cut_off(modules: &Modules, ready: impl AsyncFn() -> bool) {
    let worker = modules.worker(1).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (cut, cut_off) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(worker.run(
        async move {
            let _ = stopped.await;
        },
        async move {
            let _ = cut_off.await;
        },
    ));
    wait_until("the job never starts", ready).await;
    stop.send(()).unwrap();
    cut.send(()).unwrap();
    // Job `held` không bao giờ tự xong: worker kết thúc được nghĩa là nó cắt job chứ không chờ.
    tokio::time::timeout(WAIT, task).await.expect("the worker waits for the held job").unwrap();
}

/// Lần chạy của các job đang chờ (`attempts` tính lúc worker nhận job).
async fn pending_attempts(modules: &Modules) -> Vec<(Uuid, i32)> {
    let pending = modules.worker(1).unwrap().list("reports", JobStatus::Pending, 10).await.unwrap();
    pending.iter().map(|job| (job.id, job.attempts)).collect()
}

/// Dừng mà không chờ được job đang chạy (tắt máy quá hạn): job bị cắt ngang hết lease ngay — worker khác chạy lại nó
/// luôn, không phải chờ hết lease (5 phút). Lần chạy dở vẫn tính, như khi máy chết.
#[tokio::test]
async fn job_bi_cat_khi_dung_chay_lai_ngay() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let id = enqueue(&database, "held", EnqueueOptions::default()).await.unwrap();

        run_then_cut_off(&modules, async || pending_attempts(&modules).await == [(id, 1)]).await;

        assert!(recorder.runs.lock().unwrap().is_empty());
        assert_eq!(pending_attempts(&modules).await, [(id, 1)]);
        // Lần chạy lại không bị giữ: chạy xong ngay.
        recorder.release.store(true, Ordering::SeqCst);
        assert_eq!(modules.worker(1).unwrap().run_once().await.unwrap(), 1);
        let runs = recorder.runs.lock().unwrap();
        assert_eq!(runs.iter().map(|run| (run.id, run.attempt)).collect::<Vec<_>>(), [(id, 2)]);
    })
    .await
    .unwrap();
}

/// Job dài hơn khoảng giữa hai lần khởi động lại, bị cắt ở mọi lần chạy: không chạy lại mãi — hết số lần thì vào
/// dead-letter queue (lượt dọn), móc `gave_up` chạy.
#[tokio::test]
async fn job_bi_cat_moi_lan_vao_dead_letter_queue() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let options = EnqueueOptions::default().max_attempts(2);
        let id = enqueue(&database, "held", options).await.unwrap();

        for attempt in 1..=2 {
            run_then_cut_off(&modules, async || {
                pending_attempts(&modules).await == [(id, attempt)]
            })
            .await;
        }

        // Worker mới dọn ngay ở lượt đầu: job hết số lần, không lấy lại.
        let worker = modules.worker(1).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 0);
        assert!(recorder.runs.lock().unwrap().is_empty());
        let failed = worker.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert_eq!(failed.iter().map(|job| (job.id, job.attempts)).collect::<Vec<_>>(), [(id, 2)]);
        let error = failed[0].last_error.clone().unwrap();
        assert!(error.contains("stopped during the last attempt"), "{error}");
        let gave_up = recorder.gave_up.lock().unwrap();
        assert_eq!(gave_up.iter().map(|(job, _)| *job).collect::<Vec<_>>(), [id]);
    })
    .await
    .unwrap();
}

/// Job bị cắt đúng lần thử cuối trong lúc một worker khác vẫn chạy (lượt dọn mỗi giờ của nó đã qua): không nằm tới
/// lượt dọn kế (một giờ) — worker kia đưa nó vào dead-letter queue sau một phần năm lease, móc `gave_up` chạy.
#[tokio::test]
async fn job_bi_cat_o_lan_cuoi_vao_dead_letter_khong_cho_mot_gio() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let live = modules.worker(1).unwrap().lease(Duration::from_secs(1));
        assert_eq!(live.run_once().await.unwrap(), 0, "first round: cleanup done");
        let options = EnqueueOptions::default().max_attempts(1);
        let id = enqueue(&database, "held", options).await.unwrap();

        run_then_cut_off(&modules, async || pending_attempts(&modules).await == [(id, 1)]).await;

        // Một phần năm lease (200 ms) sau lượt trước, lượt kế của worker đang chạy dọn job hết lượt.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(live.run_once().await.unwrap(), 0);
        assert!(recorder.runs.lock().unwrap().is_empty());
        let failed = live.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert_eq!(failed.iter().map(|job| (job.id, job.attempts)).collect::<Vec<_>>(), [(id, 1)]);
        let gave_up = recorder.gave_up.lock().unwrap();
        assert_eq!(gave_up.iter().map(|(job, _)| *job).collect::<Vec<_>>(), [id]);
    })
    .await
    .unwrap();
}

/// Cắt lúc job đã bị worker khác nhận lại (giữ hết hạn của worker này, worker khác đang giữ): không đụng giữ của
/// worker kia — job không chạy chồng.
#[tokio::test]
async fn cat_khi_worker_khac_da_nhan_lai_khong_dung_giu_cua_no() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let id = enqueue(&database, "held", EnqueueOptions::default()).await.unwrap();
        let backend = database.write().get_database_backend();
        let until = Timestamp::now() + SignedDuration::from_mins(5);

        run_then_cut_off(&modules, async || {
            if pending_attempts(&modules).await != [(id, 1)] {
                return false;
            }
            // Giả lập worker khác đã nhận lại job (như khi giữ của worker này hết hạn).
            let sql = "UPDATE reports_jobs SET claimed_by = $1, claimed_until = $2 WHERE id = $3";
            let values = ["other-worker".into(), until.into(), id.into()];
            let update = autoxide_kernel::database::statement(backend, sql, values);
            database.write().execute_raw(update).await.unwrap();
            true
        })
        .await;

        assert!(recorder.runs.lock().unwrap().is_empty());
        assert_eq!(modules.worker(1).unwrap().run_once().await.unwrap(), 0);
        let sql = "SELECT COUNT(*) FROM reports_jobs \
                   WHERE id = $1 AND claimed_by = $2 AND claimed_until > $3";
        let values = [id.into(), "other-worker".into(), Timestamp::now().into()];
        let query = autoxide_kernel::database::statement(backend, sql, values);
        let row = database.write().query_one_raw(query).await.unwrap().unwrap();
        assert_eq!(row.try_get_by_index::<i64>(0).unwrap(), 1);
    })
    .await
    .unwrap();
}

/// Cắt lúc job đã ghi kết quả (đã vào dead-letter queue, móc `gave_up` đang chạy): job không bị đưa trở lại hàng đợi.
#[tokio::test]
async fn cat_sau_khi_job_ghi_ket_qua_khong_dua_lai_hang_doi() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        recorder.fail.store(true, Ordering::SeqCst);
        let options = EnqueueOptions::default().max_attempts(1);
        let id = enqueue(&database, "held-gave-up", options).await.unwrap();

        let gave_up_started = || async { recorder.gave_up_started.load(Ordering::SeqCst) };
        run_then_cut_off(&modules, gave_up_started).await;

        // Móc bị cắt giữa chừng; job vẫn ở dead-letter queue, không ai giữ lại để chạy.
        assert!(recorder.gave_up.lock().unwrap().is_empty());
        let worker = modules.worker(1).unwrap();
        assert!(worker.list("reports", JobStatus::Pending, 10).await.unwrap().is_empty());
        assert_eq!(worker.run_once().await.unwrap(), 0);
        let failed = worker.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert_eq!(failed.iter().map(|job| job.id).collect::<Vec<_>>(), [id]);
        assert!(failed[0].last_error.as_deref().unwrap().contains("the mail server is down"));
    })
    .await
    .unwrap();
}

/// Handler panic: ghi như một lần lỗi rồi vào dead-letter queue. Job đã chạy đủ số lần mà lần
/// cuối không ghi được kết quả (tiến trình chết): không lấy lại nữa, lượt dọn đưa vào
/// dead-letter queue.
#[tokio::test]
async fn panic_va_tien_trinh_chet_vao_dead_letter_queue() {
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let once = || EnqueueOptions::default().max_attempts(1);
        enqueue(&database, "panic", once()).await;
        let worker = modules.worker(4).unwrap();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        let failed = worker.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].last_error.as_deref(), Some("the job handler panicked"));
        // Panic ở lượt thử cuối: móc `gave_up` chạy đúng một lần.
        {
            let hooks = recorder.gave_up.lock().unwrap();
            assert_eq!(hooks.len(), 1);
            assert_eq!(hooks[0].1, "the job handler panicked");
        }

        // Chạy hết lượt mà tiến trình chết: còn giữ, hết hạn giữ từ lâu (quá ân hạn một phần năm lease), chưa ghi kết quả.
        let stuck = enqueue(&database, "ada", once()).await.unwrap();
        use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
        let crashed = Query::update()
            .table(Alias::new("reports_jobs"))
            .value(Alias::new("attempts"), 1)
            .value(Alias::new("claimed_by"), "dead")
            .value(Alias::new("claimed_until"), Timestamp::now() - SignedDuration::from_mins(10))
            .and_where(Expr::col(Alias::new("id")).eq(stuck))
            .to_owned();
        assert_eq!(database.write().execute(&crashed).await.unwrap().rows_affected(), 1);
        let fresh = modules.worker(4).unwrap();
        assert_eq!(fresh.run_once().await.unwrap(), 0, "not claimed again");
        let failed = fresh.list("reports", JobStatus::Failed, 10).await.unwrap();
        assert!(failed.iter().any(|job| job.id == stuck), "{failed:?}");
        // Tiến trình chết ở lượt thử cuối: lượt dọn vẫn gọi móc `gave_up` (không chỉ đưa vào dead-letter queue), đúng
        // một lần — các vòng sau không gọi lại.
        assert_eq!(fresh.run_once().await.unwrap(), 0);
        let hooks = recorder.gave_up.lock().unwrap();
        assert_eq!(hooks.len(), 2, "{hooks:?}");
        assert_eq!(hooks[1].0, stuck);
        assert!(hooks[1].1.contains("worker stopped"), "{}", hooks[1].1);
    })
    .await
    .unwrap();
}

/// Đo tốc độ của riêng job queue (bộ chạy không làm gì): xếp `N` job rồi đếm thời gian một worker (4 job cùng lúc, như
/// mặc định `AUTOXIDE_JOBS_CONCURRENCY`) chạy hết. Chạy tay:
/// `cargo test --release -p autoxide-kernel --test integration do_toc_do_job_queue -- --ignored --nocapture`
/// (thêm `TEST_DATABASE_URL` cho Postgres). Số in ra: job / giây.
#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_toc_do_job_queue() {
    const N: usize = 3000;
    TestDatabase::run(async |test| {
        let (database, modules, recorder) = setup(test, Vec::new()).await;
        let queue = JobQueue::new("reports");
        let tenant = TenantContext::default_on(database.clone());
        for chunk in 0..N / 100 {
            let write_tx = tenant.db().begin_write().await.unwrap();
            for i in 0..100 {
                let job = SendReport { to: format!("user-{chunk}-{i}") };
                queue.enqueue(&write_tx, &tenant, &job, EnqueueOptions::default()).await.unwrap();
            }
            write_tx.commit().await.unwrap();
        }
        let worker = modules.worker(4).unwrap();
        let started = std::time::Instant::now();
        let mut done = 0;
        while done < N {
            done += worker.run_once().await.unwrap();
        }
        let elapsed = started.elapsed();
        assert_eq!(recorder.runs.lock().unwrap().len(), N);
        println!(
            "job queue: {N} job trong {:.2} s = {:.0} job/giây",
            elapsed.as_secs_f64(),
            N as f64 / elapsed.as_secs_f64()
        );
    })
    .await
    .unwrap();
}
