//! Claim của job queue khi nhiều worker / task chạy cùng lúc, trên database gate đang chọn: SQLite claim bằng
//! `UPDATE … RETURNING`, Postgres bằng CTE `MATERIALIZED` + `FOR UPDATE SKIP LOCKED`. Module thử và cách xếp job ở
//! `job.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::host::job::{ClaimRequest, claim_for};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use jiff::SignedDuration;
use uuid::Uuid;

use super::job::{enqueue, setup};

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
