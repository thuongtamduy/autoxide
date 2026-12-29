// Test của việc chạy một job: chờ khi khách đang dựng, và giữ job khi gia hạn lỗi (chạy trên cả SQLite và Postgres).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_testkit::TestDatabase;
use serde::Serialize;

use super::*;
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::job::{ClaimRequest, Job, JobQueue, claim_for};
use crate::migration::{Migrator, ModuleMigrations};

#[test]
fn cho_tang_dan_roi_dung_o_muc_tran() {
    let waits: Vec<i64> = (1..=8).map(|times| waiting_delay(times).as_secs()).collect();
    assert_eq!(waits, [30, 60, 120, 240, 480, 900, 900, 900]);
    assert_eq!(waiting_delay(u32::MAX).as_secs(), 900);
}

#[test]
fn dem_theo_tung_job_va_quen_khi_job_chay() {
    let bounces = Bounces::default();
    let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
    assert_eq!(bounces.bump(a).1, 1);
    assert_eq!(bounces.bump(a).1, 2);
    assert_eq!(bounces.bump(b).1, 1);
    bounces.forget(a);
    assert_eq!(bounces.bump(a).1, 1, "a job that ran starts again");
}

#[derive(Serialize)]
struct Long;

impl Job for Long {
    const KIND: &'static str = "kernel.test_long";
}

const TABLE: &str = "kernel_jobs";

// Database với bảng job của kernel và một job của cả database.
async fn database_with_job(test: &TestDatabase) -> (Database, Uuid) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    let id = JobQueue::new("kernel")
        .enqueue_database(&crate::db::Raw::of(database.write()), &Long, Default::default())
        .await
        .unwrap()
        .unwrap();
    (database, id)
}

// Worker `worker` nhận job tới hạn (giữ `lease`); trả lúc nhận (lấy trước khi tính hạn giữ, như worker thật) và số
// job nhận được.
async fn claim(database: &Database, worker: &str, lease: Duration) -> (Instant, usize) {
    let claimed_at = Instant::now();
    let now = Timestamp::now();
    let until = now + SignedDuration::try_from(lease).unwrap();
    let request = ClaimRequest::new(TABLE, worker, now, until, 1);
    let jobs = claim_for(database.backend()).claim(database, &request).await.unwrap();
    (claimed_at, jobs.len())
}

// Gia hạn lỗi liên tục (database báo lỗi; ở đây: câu gia hạn nhắm bảng không tồn tại): worker A phải dừng job TRƯỚC khi hạn
// giữ của lần nhận hết — sau đó worker B nhận được job, và hai lần chạy không được chồng nhau. Trước khi sửa, A chỉ ghi
// log rồi chạy tiếp mãi trong lúc B đã nhận.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gia_han_loi_lien_tuc_thi_dung_truoc_khi_worker_khac_nhan() {
    TestDatabase::run(async |test| {
        let (database, id) = database_with_job(test).await;
        // Lease 3 giây: dừng sớm hơn hạn 300 ms — đủ rộng cho máy CI chậm.
        let lease = Duration::from_secs(3);
        let (claimed_at, taken) = claim(&database, "worker-a", lease).await;
        assert_eq!(taken, 1);
        let running = Arc::new(AtomicBool::new(true));
        let a = {
            let (running, database) = (Arc::clone(&running), database.clone());
            tokio::spawn(async move {
                let failing = "kernel_missing_jobs";
                let outcome = tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(30)) => None,
                    lost = keep_claim(&database, failing, "worker-a", id, lease, claimed_at) => Some(lost),
                };
                // Future của job đã bị bỏ (select! xong): từ đây A không còn chạy job.
                running.store(false, Ordering::SeqCst);
                (outcome, claimed_at.elapsed())
            })
        };
        // B thử nhận liên tục; nhận được thì A phải đã dừng.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, taken) = claim(&database, "worker-b", Duration::from_secs(300)).await;
            if taken == 1 {
                assert!(!running.load(Ordering::SeqCst), "worker B took the job while A still runs it");
                break;
            }
            assert!(Instant::now() < deadline, "worker B never took the job");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (outcome, stopped_after) = a.await.unwrap();
        let reason = outcome.expect("the job must be stopped, not run to the end");
        assert!(reason.contains("could not be renewed"), "{reason}");
        assert!(stopped_after < lease, "stopped after {stopped_after:?}, the lease is {lease:?}");
    })
    .await
    .unwrap();
}

// Gia hạn được thì giữ tiếp quá hạn ban đầu, worker khác không nhận; job xong trước thì vòng gia hạn bị bỏ.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gia_han_duoc_thi_giu_qua_han_ban_dau() {
    TestDatabase::run(async |test| {
        let (database, id) = database_with_job(test).await;
        let lease = Duration::from_millis(1500);
        let (claimed_at, taken) = claim(&database, "worker-a", lease).await;
        assert_eq!(taken, 1);
        let a = {
            let database = database.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = tokio::time::sleep(lease * 3) => None,
                    lost = keep_claim(&database, TABLE, "worker-a", id, lease, claimed_at) => Some(lost),
                }
            })
        };
        let until = Instant::now() + lease * 3;
        while Instant::now() + Duration::from_millis(100) < until {
            let (_, taken) = claim(&database, "worker-b", Duration::from_secs(300)).await;
            assert_eq!(taken, 0, "worker B took a job whose lease is being renewed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(a.await.unwrap(), None, "the job ran to its end");
    })
    .await
    .unwrap();
}

// Một transaction ghi dài trên cùng database, lâu hơn hạn giữ (của chính job đó hay việc khác): trên SQLite nó giữ khoá ghi
// duy nhất nên không gia hạn được, nhưng cũng không worker nào nhận được job. Job chạy tiếp, và phần giữ được gia hạn ngay khi
// khoá ghi nhả.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transaction_ghi_dai_hon_han_giu_khong_lam_mat_job() {
    TestDatabase::run(async |test| {
        let (database, id) = database_with_job(test).await;
        let lease = Duration::from_millis(1500);
        let (claimed_at, taken) = claim(&database, "worker-a", lease).await;
        assert_eq!(taken, 1);
        let work = async {
            let transaction = database.begin_write().await.unwrap();
            // Giữ khoá ghi thật (SQLite chỉ khoá từ lần ghi đầu).
            let nothing = Query::update()
                .table(Alias::new(TABLE))
                .value(Alias::new("claimed_by"), "nobody")
                .and_where(Expr::col(Alias::new("id")).eq(Uuid::nil()))
                .to_owned();
            transaction.execute(&nothing).await.unwrap();
            tokio::time::sleep(lease * 2).await;
            transaction.commit().await.unwrap();
            // Chờ tới lần gia hạn sau khi khoá ghi nhả (có trần: hỏng thì đỏ thay vì treo).
            let renewed = Query::select()
                .column(Alias::new("id"))
                .from(Alias::new(TABLE))
                .and_where(Expr::col(Alias::new("claimed_by")).eq("worker-a"))
                .and_where(Expr::col(Alias::new("claimed_until")).gt(Timestamp::now()))
                .to_owned();
            tokio::time::timeout(Duration::from_secs(60), async {
                while database.write().query_one(&renewed).await.unwrap().is_none() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        };
        tokio::select! {
            () = work => {}
            lost = keep_claim(&database, TABLE, "worker-a", id, lease, claimed_at) => {
                panic!("the job was stopped: {lost}")
            }
        }
    })
    .await
    .unwrap();
}
