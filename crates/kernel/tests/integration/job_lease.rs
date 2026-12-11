//! Job chạy lâu hơn hạn giữ: worker gia hạn giữ trong lúc chạy nên worker khác không
//! lấy lại và chạy chồng; mất quyền giữ thì job bị dừng. Chạy trên database gate đang chọn.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use serde::Serialize;

#[derive(Serialize)]
struct Slow;

impl Job for Slow {
    const KIND: &'static str = "slow.run";
}

/// Chạy 4 giây (hay, khi `hold` bật, tới khi bị worker dừng); đếm lần bắt đầu và lần chạy xong.
#[derive(Default)]
struct Sleeper {
    started: AtomicUsize,
    finished: AtomicUsize,
    /// Job không tự xong: test đợi theo trạng thái, không theo đồng hồ — máy CI bận lâu cỡ nào job vẫn đang chạy.
    hold: AtomicBool,
}

#[async_trait::async_trait]
impl JobHandler for Sleeper {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.started.fetch_add(1, Ordering::SeqCst);
        if self.hold.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(Duration::from_secs(4)).await;
        self.finished.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct SlowModule(Arc<Sleeper>);

impl Module for SlowModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "slow",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "slow",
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
        context.job(
            JobRegistration::new("slow.run", self.0.clone()).timeout(Duration::from_secs(30)),
        )?;
        Ok(())
    }
}

async fn setup(test: &TestDatabase) -> (Database, Modules, Arc<Sleeper>) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let sleeper = Arc::new(Sleeper::default());
    let mut modules = Modules::new(vec![Box::new(SlowModule(sleeper.clone()))]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    let tenant = TenantContext::default_on(database.clone());
    let write_tx = tenant.db().begin_write().await.unwrap();
    JobQueue::new("slow")
        .enqueue(&write_tx, &tenant, &Slow, EnqueueOptions::default())
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    (database, modules, sleeper)
}

#[tokio::test]
async fn job_dai_duoc_gia_han_lease() {
    TestDatabase::run(async |test| {
        let (_database, modules, sleeper) = setup(test).await;
        // Hạn giữ 2 giây, job chạy 4 giây: không gia hạn thì worker thứ hai lấy lại được. Không ngắn hơn: mỗi lần gia
        // hạn có hạn chót, máy CI chậm (SQLite tranh bên ghi với worker thứ hai) không được làm job bị bỏ giữa chừng.
        let first = modules.worker(1).unwrap().lease(Duration::from_secs(2));
        let second = modules.worker(1).unwrap().lease(Duration::from_secs(2));
        let running = tokio::spawn(async move { first.run_once().await.unwrap() });
        let mut stolen = 0;
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            stolen += second.run_once().await.unwrap();
        }
        assert_eq!(running.await.unwrap(), 1);
        assert_eq!(stolen, 0, "the second worker must not take the job while it runs");
        assert_eq!(sleeper.started.load(Ordering::SeqCst), 1);
        assert_eq!(sleeper.finished.load(Ordering::SeqCst), 1);
        // Đã xong: không còn gì để chạy.
        assert_eq!(second.run_once().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_mat_quyen_giu_thi_dung() {
    TestDatabase::run(async |test| {
        let (database, modules, sleeper) = setup(test).await;
        // Job không tự xong: nó chỉ dừng được khi worker thấy mất quyền giữ. Job tự xong sau 4 giây thì máy bận quá 4
        // giây giữa lúc job bắt đầu và lúc lấy job đi làm test đỏ oan.
        sleeper.hold.store(true, Ordering::SeqCst);
        let worker = modules.worker(1).unwrap().lease(Duration::from_millis(1500));
        let running = tokio::spawn(async move { worker.run_once().await.unwrap() });
        // Chờ tới khi job thật sự bắt đầu (máy CI bận có thể mất vài giây để worker lấy job), thay vì ngủ một khoảng
        // cố định rồi mới kiểm. Hạn chỉ chặn treo vô hạn.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while sleeper.started.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(sleeper.started.load(Ordering::SeqCst), 1);
        // Ai đó (lệnh vận hành, worker khác sau khi hết hạn) lấy job đi.
        let backend = database.write().get_database_backend();
        let sql = "UPDATE slow_jobs SET claimed_by = 'someone-else'";
        database
            .write()
            .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
            .await
            .unwrap();

        // Worker dừng job ở lần gia hạn kế tiếp; không dừng thì job treo mãi và hạn này báo.
        tokio::time::timeout(Duration::from_secs(60), running)
            .await
            .expect("the worker keeps running a job it no longer holds")
            .unwrap();
        assert_eq!(sleeper.finished.load(Ordering::SeqCst), 0);
        let check = "SELECT claimed_by FROM slow_jobs WHERE completed_at IS NULL";
        let row = database
            .read()
            .query_one_raw(autoxide_kernel::database::statement(backend, check, []))
            .await
            .unwrap()
            .unwrap();
        // Không ghi đè dòng của bên đã lấy job.
        assert_eq!(row.try_get::<String>("", "claimed_by").unwrap(), "someone-else");
    })
    .await
    .unwrap();
}
