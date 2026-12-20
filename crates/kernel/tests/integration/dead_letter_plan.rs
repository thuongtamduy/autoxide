//! Kế hoạch truy vấn của danh sách job hỏng hẳn (`GET /kernel/dead-letter/jobs`): đi theo index một phần
//! `<module>_jobs_dead_letter_idx` `(tenant_id, id) WHERE failed_at IS NOT NULL AND completed_at IS NULL` (nâng cấp bảng
//! phụ `h0001` của kernel), không đọc mọi job của khách rồi sắp lại. Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Số job dựng sẵn: đủ lớn để Postgres thích index hơn quét cả bảng.
const ROWS: usize = 2000;
/// Một trên chừng này job hỏng hẳn.
const FAILED_EVERY: usize = 40;

#[derive(Debug, Serialize, Deserialize)]
struct Noop;

impl Job for Noop {
    const KIND: &'static str = "demo.noop";
}

struct Runs;

#[async_trait::async_trait]
impl JobHandler for Runs {
    async fn run(&self, _: &JobContext) -> Result<(), Error> {
        Ok(())
    }
}

struct Demo(Arc<Mutex<Option<JobQueue>>>);

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| helper_tables(plan, "demo", &[HelperTable::Jobs]),
                |plan| drop_helper_tables(plan, "demo", &[HelperTable::Jobs]),
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<JobQueue>()?);
        context.job(JobRegistration::new(Noop::KIND, Arc::new(Runs)))?;
        Ok(())
    }
}

#[tokio::test]
async fn danh_sach_job_hong_di_theo_index_mot_phan() {
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read"])
            .module(Demo(queue.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let mut ids = Vec::new();
        for _ in 0..ROWS {
            let id = jobs
                .enqueue(&transaction, &tenant, &Noop, EnqueueOptions::default())
                .await
                .unwrap()
                .unwrap();
            ids.push(id);
        }
        transaction.commit().await.unwrap();
        // Phần lớn đã chạy xong; một phần nhỏ hỏng hẳn (dead-letter).
        let database = autoxide_testkit::all_tenants(app.database());
        let tx = database.begin_write().await.unwrap();
        let now = Timestamp::now();
        tx.sql("UPDATE demo_jobs SET completed_at = :at").bind("at", now).execute().await.unwrap();
        for id in ids.iter().step_by(FAILED_EVERY) {
            tx.sql("UPDATE demo_jobs SET completed_at = NULL, failed_at = :at WHERE id = :id")
                .bind("at", now)
                .bind("id", *id)
                .execute()
                .await
                .unwrap();
        }
        if test.backend() == DatabaseBackend::Postgres {
            tx.sql("ANALYZE demo_jobs").execute().await.unwrap();
        }
        tx.commit().await.unwrap();

        for query in ["limit=20", "limit=20&order=asc"] {
            let url = format!("/api/v1/kernel/dead-letter/jobs?module=demo&{query}");
            let (answer, statements) = app.statements(app.get(&url).token("ops").send()).await;
            let answer = answer.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.json());
            assert_eq!(answer.json()["data"].as_array().unwrap().len(), 20, "{}", answer.json());
            let list = statements
                .iter()
                .find(|sql| sql.contains("FROM \"demo_jobs\"") && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            let plan = plan(&database, test.backend(), tenant.id().as_uuid(), list).await;
            let message = format!("{:?} {query}: {list}\n{plan:#?}", test.backend());
            assert!(
                plan.iter().any(|line| line.contains("demo_jobs_dead_letter_idx")),
                "{message}"
            );
            // Index khớp lọc + sắp + id: không còn bước sắp (`TEMP B-TREE` của SQLite, nút `Sort` của Postgres).
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE")
                    && !line
                        .trim_start()
                        .trim_start_matches("->")
                        .trim_start()
                        .starts_with("Sort")),
                "{message}"
            );
        }
    })
    .await
    .unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số (khách là khách của dữ liệu dựng ở trên).
async fn plan(
    database: &autoxide_kernel::db::AllTenants<'_>,
    backend: DatabaseBackend,
    tenant: Uuid,
    sql: &str,
) -> Vec<String> {
    if backend == DatabaseBackend::Sqlite {
        return database
            .read()
            .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
            .all::<(i64, i64, i64, String)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect();
    }
    let mut inlined = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        let before = &inlined[inlined.len().saturating_sub(30)..];
        let value = if before.ends_with("LIMIT ") {
            "21".to_owned()
        } else if before.contains("tenant_id\" = ") {
            format!("'{tenant}'::uuid")
        } else if before.contains("hidden\" = ") {
            // Lọc job ẩn (`hidden` NULL hay FALSE).
            "false".to_owned()
        } else {
            "'x'".to_owned()
        };
        inlined.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    inlined.push_str(rest);
    database
        .read()
        .sql(&format!("EXPLAIN {inlined}"))
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(line,)| line)
        .collect()
}
