//! Job theo dõi được: job hỏng hẳn hiện `failed` kèm lỗi; chạy lại cần
//! `kernel.jobs.manage`, ghi event, đưa job về hàng đợi.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct Boom;

impl Job for Boom {
    const KIND: &'static str = "demo.boom";
}

struct Explodes;

#[async_trait::async_trait]
impl JobHandler for Explodes {
    async fn run(&self, _: &JobContext) -> Result<(), Error> {
        Err(Error::internal("the partner did not answer"))
    }
}

struct Demo(Arc<Mutex<Option<JobQueue>>>);

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "demo",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "demo",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::job::JobQueue>()?);
        context.job(JobRegistration::new(Boom::KIND, Arc::new(Explodes)))?;
        Ok(())
    }
}

#[tokio::test]
async fn job_hong_hien_failed_va_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read", "kernel.jobs.manage"])
            .user("clerk", 2, &[])
            .module(Demo(queue.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let tenant =
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(app.database().clone())
                .default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let id = jobs
            .enqueue(&transaction, &tenant, &Boom, EnqueueOptions::default().max_attempts(1))
            .await
            .unwrap()
            .unwrap();
        autoxide_kernel::unstable::job::runs::track(
            &transaction,
            &tenant,
            "demo",
            id,
            Boom::KIND,
            "Demo job",
            Some(uuid::Uuid::from_u128(2)),
            None,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let failed =
            app.get(&format!("/api/v1/kernel/jobs/{id}")).token("clerk").send().await.unwrap();
        assert_eq!(
            failed.status_code(),
            StatusCode::OK,
            "người yêu cầu xem được: {}",
            failed.json()
        );
        assert_eq!(failed.json()["data"]["status"], "failed");
        assert!(failed.json()["data"]["error"].as_str().unwrap().contains("partner"));

        let denied = app
            .post(&format!("/api/v1/kernel/jobs/{id}/retry"))
            .token("clerk")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let retried =
            app.post(&format!("/api/v1/kernel/jobs/{id}/retry")).token("ops").send().await.unwrap();
        assert_eq!(retried.status_code(), StatusCode::OK, "{}", retried.json());
        assert_eq!(retried.json()["data"]["status"], "queued");
        let again =
            app.post(&format!("/api/v1/kernel/jobs/{id}/retry")).token("ops").send().await.unwrap();
        assert_eq!(
            (again.status_code(), again.json()["code"].as_str()),
            (StatusCode::CONFLICT, Some("kernel.job_not_failed"))
        );
        let all =
            app.get("/api/v1/kernel/jobs?status=queued").token("ops").send().await.unwrap().json();
        assert_eq!(
            all["data"].as_array().unwrap().len(),
            1,
            "`kernel.jobs.read` thấy job của người khác"
        );

        // Qua MCP: job hỏng lại thì tool chạy lại và xem được như REST.
        while worker.run_once().await.unwrap() > 0 {}
        let mcp = app.mcp("ops").await.unwrap();
        let call = async |name: &str| {
            let result = mcp
                .call_tool(autoxide_testkit::tool(name, serde_json::json!({"id": id})))
                .await
                .unwrap();
            assert_eq!(result.is_error, Some(false), "{result:?}");
            result.structured_content.unwrap()
        };
        assert_eq!(call("kernel.get_job").await["data"]["status"], "failed");
        assert_eq!(call("kernel.retry_job").await["data"]["status"], "queued");
        let rest = app.get(&format!("/api/v1/kernel/jobs/{id}")).token("ops").send().await.unwrap();
        assert_eq!(call("kernel.get_job").await, rest.json());
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

// Danh sách job phân trang keyset trong database: nhiều dòng hơn `limit`, theo `next_cursor` tới hết không
// trùng / sót, cả hai chiều; người không có `kernel.jobs.read` chỉ thấy job của mình; lọc sai và tham số trang
// sai báo chung một lỗi 422.
#[tokio::test]
async fn danh_sach_job_phan_trang_theo_con_tro() {
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read"])
            .user("clerk", 2, &[])
            .module(Demo(queue.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let tenant =
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(app.database().clone())
                .default_tenant();
        let mut ids = Vec::new();
        for index in 0..5u128 {
            let transaction = tenant.db().begin_write().await.unwrap();
            let id = jobs
                .enqueue(&transaction, &tenant, &Boom, EnqueueOptions::default())
                .await
                .unwrap()
                .unwrap();
            // Hai job đầu do `clerk` (user 2) yêu cầu, còn lại của người khác.
            let by = if index < 2 { 2 } else { 3 };
            autoxide_kernel::unstable::job::runs::track(
                &transaction,
                &tenant,
                "demo",
                id,
                Boom::KIND,
                "Demo job",
                Some(uuid::Uuid::from_u128(by)),
                None,
            )
            .await
            .unwrap();
            transaction.commit().await.unwrap();
            ids.push(id.to_string());
        }
        let walk = async |order: &str| -> Vec<String> {
            let mut seen = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut path = format!("/api/v1/kernel/jobs?limit=2&order={order}");
                if let Some(cursor) = &cursor {
                    path.push_str(&format!("&cursor={cursor}"));
                }
                let page = app.get(&path).token("ops").send().await.unwrap().json();
                assert_eq!(page["pagination"]["limit"], 2, "{page}");
                seen.extend(
                    page["data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|job| job["id"].as_str().unwrap().to_owned()),
                );
                match page["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => return seen,
                }
            }
        };
        assert_eq!(walk("asc").await, ids);
        let mut newest_first = ids.clone();
        newest_first.reverse();
        assert_eq!(walk("desc").await, newest_first);

        let counted = app
            .get("/api/v1/kernel/jobs?limit=1&count=true")
            .token("ops")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(counted["pagination"]["total"], 5);
        let mine =
            app.get("/api/v1/kernel/jobs?count=true").token("clerk").send().await.unwrap().json();
        assert_eq!(mine["pagination"]["total"], 2, "không có `kernel.jobs.read`: chỉ job của mình");
        assert_eq!(mine["data"].as_array().unwrap().len(), 2);

        let wrong =
            app.get("/api/v1/kernel/jobs?status=done&limit=0").token("ops").send().await.unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<String> = wrong.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["status", "limit"]);
    })
    .await
    .unwrap();
}

// Lệnh `autoxide jobs retry` đi cùng đường với REST: job về hàng đợi, dòng theo dõi về `queued`, ghi event
// `kernel.job_retried` trong đúng khách của job.
#[tokio::test]
async fn lenh_chay_lai_dua_dong_theo_doi_ve_queued_va_ghi_event() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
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
        let id = jobs
            .enqueue(&transaction, &tenant, &Boom, EnqueueOptions::default().max_attempts(1))
            .await
            .unwrap()
            .unwrap();
        autoxide_kernel::unstable::job::runs::track(
            &transaction,
            &tenant,
            "demo",
            id,
            Boom::KIND,
            "Demo job",
            None,
            None,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}

        worker.retry("demo", id).await.unwrap();
        let view =
            app.get(&format!("/api/v1/kernel/jobs/{id}")).token("ops").send().await.unwrap().json();
        assert_eq!(view["data"]["status"], "queued", "{view}");
        let events = tenant
            .db()
            .read_latest()
            .sql("SELECT name FROM kernel_events WHERE tenant_id = :tenant AND name = 'kernel.job_retried'")
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(worker.retry("demo", id).await.unwrap_err().code(), "job_not_found");
    })
    .await
    .unwrap();
}

/// Dòng theo dõi của job đã thành job ẩn khỏi nhân sự của khách (dòng có từ trước khi `track` biết từ chối, hay job
/// được đánh dấu sau): `POST /kernel/jobs/{id}/retry` như không có (404), không chạy lại, không ghi event — cùng câu trả
/// lời với dead-letter.
#[tokio::test]
async fn chay_lai_dong_theo_doi_cua_job_an_nhu_khong_co() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read", "kernel.jobs.manage"])
            .module(Demo(queue.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let id = jobs
            .enqueue(&transaction, &tenant, &Boom, EnqueueOptions::default().max_attempts(1))
            .await
            .unwrap()
            .unwrap();
        autoxide_kernel::unstable::job::runs::track(
            &transaction,
            &tenant,
            "demo",
            id,
            Boom::KIND,
            "Demo job",
            None,
            None,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE demo_jobs SET hidden = TRUE WHERE id = :id")
            .bind("id", id)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let retry = app.post(&format!("/api/v1/kernel/jobs/{id}/retry")).token("ops").send().await;
        let retry = retry.unwrap();
        assert_eq!(retry.status_code(), StatusCode::NOT_FOUND, "{}", retry.json());
        let failed = worker.list("demo", autoxide_kernel::job::JobStatus::Failed, 10).await.unwrap();
        assert!(failed.iter().any(|job| job.id == id), "still failed, not queued again: {failed:?}");
        let events = tenant
            .db()
            .read_latest()
            .sql("SELECT name FROM kernel_events WHERE tenant_id = :tenant AND name = 'kernel.job_retried'")
            .all::<(String,)>()
            .await
            .unwrap();
        assert!(events.is_empty(), "{events:?}");
    })
    .await
    .unwrap();
}
