//! Job tự hoãn (`Deferred`) trên database gate đang chọn: về hàng đợi tới lúc nó nêu, không tính lần thử — hoãn bao
//! nhiêu lần cũng không vào dead-letter queue; nhiều worker cùng lúc không chạy trùng.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, JobStatus,
};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration as SignedDuration, Timestamp};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::job::{Deferred, MAX_DEFER};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use serde::Serialize;

#[derive(Serialize)]
struct Ping {
    /// `later`: hoãn 10 phút; `past`: hoãn tới một lúc đã qua; `far`: hoãn một năm; `limit`: chỉ `slots` lần đầu chạy
    /// xong, còn lại hoãn.
    mode: String,
}

impl Job for Ping {
    const KIND: &'static str = "pings.send";
}

/// Bộ chạy: đếm lần chạy xong; hoãn theo `mode`.
#[derive(Default)]
struct Pinger {
    done: AtomicUsize,
    deferred: AtomicUsize,
    /// Lượt còn lại của `limit` (như hạn mức gửi).
    slots: Mutex<usize>,
}

#[async_trait::async_trait]
impl JobHandler for Pinger {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let wait = match job.payload["mode"].as_str() {
            Some("later") => Some(Deferred::by(std::time::Duration::from_secs(600))),
            Some("past") if self.deferred.load(Ordering::SeqCst) == 0 => {
                Some(Deferred::until(Timestamp::now() - SignedDuration::from_mins(5)))
            }
            Some("far") => Some(Deferred::until(Timestamp::now() + SignedDuration::from_days(365))),
            Some("limit") => {
                // Lấy một lượt nguyên tử: hết lượt thì hoãn.
                let mut slots = self.slots.lock().unwrap();
                let took = slots.checked_sub(1).map(|left| *slots = left);
                took.is_none().then(|| Deferred::by(std::time::Duration::from_secs(60)))
            }
            _ => None,
        };
        if let Some(wait) = wait {
            self.deferred.fetch_add(1, Ordering::SeqCst);
            return Err(wait.into());
        }
        self.done.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Pings(Arc<Pinger>);

impl Module for Pings {
    fn manifest(&self) -> Manifest {
        Manifest::new("pings", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "pings",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "pings",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
            )]
        })
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.job(JobRegistration::new("pings.send", self.0.clone()))
    }
}

async fn setup(test: &TestDatabase) -> (Database, Modules, Arc<Pinger>) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let pinger = Arc::new(Pinger::default());
    let mut modules = Modules::new(vec![Box::new(Pings(pinger.clone()))]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    (database, modules, pinger)
}

async fn enqueue(database: &Database, mode: &str, max_attempts: i32) {
    let tenant = TenantContext::default_on(database.clone());
    let transaction = tenant.db().begin_write().await.unwrap();
    let options = EnqueueOptions::default().max_attempts(max_attempts);
    let job = Ping { mode: mode.to_owned() };
    JobQueue::new("pings").enqueue(&transaction, &tenant, &job, options).await.unwrap();
    transaction.commit().await.unwrap();
}

/// Mọi job đang chờ tới hạn ngay.
async fn time_passes(database: &Database) {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    transaction
        .sql("UPDATE pings_jobs SET run_at = created_at WHERE completed_at IS NULL")
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn job_hoan_ve_hang_doi_khong_tinh_lan_thu_va_khong_vao_dead_letter() {
    TestDatabase::run(async |test| {
        let (database, modules, pinger) = setup(test).await;
        let worker = modules.worker(4).unwrap();
        // Một lần thử duy nhất: lỗi thường thì vào dead-letter ngay; hoãn thì không.
        enqueue(&database, "later", 1).await;

        for round in 0..5 {
            let before = Timestamp::now();
            assert_eq!(worker.run_once().await.unwrap(), 1, "round {round}");
            // Hẹn lại tới lúc bên chạy nêu (10 phút), chưa tới giờ thì không chạy.
            assert_eq!(worker.run_once().await.unwrap(), 0);
            let pending = worker.list("pings", JobStatus::Pending, 10).await.unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].attempts, 0, "a deferred run is not counted");
            let wait = (pending[0].run_at - before).as_secs();
            assert!((590..=610).contains(&wait), "{wait}");
            time_passes(&database).await;
        }
        assert_eq!(pinger.deferred.load(Ordering::SeqCst), 5);
        assert!(worker.list("pings", JobStatus::Failed, 10).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoan_toi_luc_da_qua_chay_lai_ngay_hoan_qua_xa_bi_kep() {
    TestDatabase::run(async |test| {
        let (database, modules, pinger) = setup(test).await;
        let worker = modules.worker(4).unwrap();

        // Lúc đã qua: tới hạn ngay, chạy lại ở lượt sau (lần này xong).
        enqueue(&database, "past", 1).await;
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(worker.run_once().await.unwrap(), 1);
        assert_eq!(pinger.done.load(Ordering::SeqCst), 1);
        assert!(worker.list("pings", JobStatus::Pending, 10).await.unwrap().is_empty());

        // Một năm sau: kẹp về `MAX_DEFER`.
        enqueue(&database, "far", 3).await;
        let before = Timestamp::now();
        assert_eq!(worker.run_once().await.unwrap(), 1);
        let pending = worker.list("pings", JobStatus::Pending, 10).await.unwrap();
        let ceiling = i64::try_from(MAX_DEFER.as_secs()).unwrap();
        let wait = (pending[0].run_at - before).as_secs();
        assert!((ceiling - 10..=ceiling + 10).contains(&wait), "{wait}");
    })
    .await
    .unwrap();
}

/// Nhiều worker (như nhiều tiến trình) cùng hàng đợi, bên chạy chỉ cho `slots` lần xong: đúng `slots` job xong, còn lại
/// chờ — mỗi job chạy đúng một lần mỗi lượt, không tốn lần thử.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_worker_cung_hoan_khong_chay_trung() {
    TestDatabase::run(async |test| {
        let (database, modules, pinger) = setup(test).await;
        *pinger.slots.lock().unwrap() = 7;
        for _ in 0..30 {
            enqueue(&database, "limit", 2).await;
        }
        let workers: Vec<_> = (0..3).map(|_| modules.worker(16).unwrap()).collect();
        let (a, b, c) =
            tokio::join!(workers[0].run_once(), workers[1].run_once(), workers[2].run_once());

        assert_eq!(a.unwrap() + b.unwrap() + c.unwrap(), 30);
        assert_eq!(pinger.done.load(Ordering::SeqCst), 7);
        assert_eq!(pinger.deferred.load(Ordering::SeqCst), 23);
        let pending = workers[0].list("pings", JobStatus::Pending, 100).await.unwrap();
        assert_eq!(pending.len(), 23);
        assert!(pending.iter().all(|job| job.attempts == 0), "{pending:?}");
        assert_eq!(workers[0].run_once().await.unwrap(), 0, "deferred jobs are not due yet");
    })
    .await
    .unwrap();
}

#[test]
fn deferred_tim_lai_duoc_tu_loi() {
    let at = Timestamp::now();
    let error: Error = Deferred::until(at).into();
    assert_eq!(error.code(), "internal_error");
    assert_eq!(Deferred::of(&error), Some(Deferred::until(at)));
    assert_eq!(Deferred::of(&Error::internal("the mail server is down")), None);
    assert_eq!(Deferred::of(&Error::not_found("x", "nothing")), None);
    // Bọc thêm một lớp vẫn tìm được.
    let wrapped = Error::internal(error);
    assert_eq!(Deferred::of(&wrapped), Some(Deferred::until(at)));
}
