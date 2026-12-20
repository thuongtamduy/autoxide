//! Dead-letter queue qua REST và MCP: liệt kê / chạy lại job module hỏng hẳn và lần giao event hỏng hẳn, chỉ trong
//! khách của người gọi; chạy lại đồng thời chỉ một lần thành công. Chạy trên database gate đang chọn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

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
        *self.0.lock().unwrap() = Some(context.kernel::<JobQueue>()?);
        context.job(JobRegistration::new(Boom::KIND, Arc::new(Explodes)))?;
        Ok(())
    }
}

async fn app(test: &TestDatabase) -> (TestApp, JobQueue) {
    let queue = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        .tenant("acme")
        .user("ops", 1, &["kernel.jobs.read", "kernel.jobs.manage"])
        .user("clerk", 2, &[])
        .user("manager", 4, &["kernel.jobs.manage"])
        .user_in("acme", "acme_ops", 3, &["kernel.jobs.read", "kernel.jobs.manage"])
        .module(Demo(queue.clone()))
        .build()
        .await
        .unwrap();
    let jobs = queue.lock().unwrap().clone().unwrap();
    (app, jobs)
}

/// Một job hỏng ngay lần đầu, của khách `tenant`.
async fn failing_job(jobs: &JobQueue, tenant: &TenantContext) -> Uuid {
    let transaction = tenant.db().begin_write().await.unwrap();
    let id = jobs
        .enqueue(&transaction, tenant, &Boom, EnqueueOptions::default().max_attempts(1))
        .await
        .unwrap()
        .unwrap();
    transaction.commit().await.unwrap();
    id
}

fn ids(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn job_hong_han_liet_ke_va_chay_lai_trong_khach() {
    TestDatabase::run(async |test| {
        let (app, jobs) = app(test).await;
        let own = failing_job(&jobs, &app.default_tenant()).await;
        let other = failing_job(&jobs, &app.tenant("acme").await.unwrap()).await;
        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}

        let list = "/api/v1/kernel/dead-letter/jobs?module=demo";
        let mine = app.get(list).token("ops").send().await.unwrap();
        assert_eq!(mine.status_code(), StatusCode::OK, "{}", mine.json());
        assert_eq!(ids(&mine.json()), [own.to_string()], "chỉ job của khách mình: {}", mine.json());
        assert_eq!(mine.json()["data"][0]["kind"], "demo.boom");
        assert!(mine.json()["data"][0]["last_error"].as_str().unwrap().contains("partner"));
        let theirs =
            app.get(list).token("acme_ops").header("autoxide-tenant", "acme").send().await.unwrap();
        assert_eq!(ids(&theirs.json()), [other.to_string()], "{}", theirs.json());

        let denied = app.get(list).token("clerk").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let missing =
            app.get("/api/v1/kernel/dead-letter/jobs?limit=0").token("ops").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let missing = missing.json();
        let fields: Vec<&str> = missing["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        assert!(
            fields.contains(&"module") && fields.contains(&"limit"),
            "báo mọi lỗi một lần: {fields:?}"
        );

        // MCP trả cùng trang như REST.
        let mcp = app.mcp("ops").await.unwrap();
        let listed =
            mcp.call_tool(tool("kernel.list_dead_jobs", json!({"module": "demo"}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(ids(&listed), [own.to_string()], "{listed}");
        assert!(listed["pagination"].is_object(), "{listed}");

        // Chỉ có `kernel.jobs.manage`, không thấy job (không `kernel.jobs.read`, không phải người yêu cầu): 404 như
        // `POST /jobs/{id}/retry`.
        let blind = app
            .post(&format!("/api/v1/kernel/dead-letter/jobs/demo/{own}/retry"))
            .token("manager")
            .send()
            .await
            .unwrap();
        assert_eq!(
            (blind.status_code(), blind.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("kernel.dead_job_not_found"))
        );

        // Khách khác không chạy lại được job của khách này (như không có).
        let foreign = app
            .post(&format!("/api/v1/kernel/dead-letter/jobs/demo/{own}/retry"))
            .token("acme_ops")
            .header("autoxide-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(
            (foreign.status_code(), foreign.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("kernel.dead_job_not_found"))
        );

        // Hai lần chạy lại cùng lúc: đúng một lần thành công.
        let retry = format!("/api/v1/kernel/dead-letter/jobs/demo/{own}/retry");
        let (first, second) = tokio::join!(
            app.post(&retry).token("ops").send(),
            app.post(&retry).token("ops").send()
        );
        let mut statuses = [first.unwrap().status_code(), second.unwrap().status_code()];
        statuses.sort();
        assert_eq!(statuses[0], StatusCode::OK, "{statuses:?}");
        assert_ne!(statuses[1], StatusCode::OK, "chỉ một lần chạy lại được: {statuses:?}");
        let after = app.get(list).token("ops").send().await.unwrap().json();
        assert!(ids(&after).is_empty(), "đã về hàng đợi: {after}");
        let theirs =
            app.get(list).token("acme_ops").header("autoxide-tenant", "acme").send().await.unwrap();
        assert_eq!(ids(&theirs.json()), [other.to_string()], "job của khách khác còn nguyên");

        // Job chạy lại thật (rồi hỏng lại, vào dead-letter lần nữa).
        while worker.run_once().await.unwrap() > 0 {}
        let again = mcp
            .call_tool(tool("kernel.retry_dead_job", json!({"module": "demo", "id": own})))
            .await
            .unwrap();
        assert_eq!(again.structured_content.unwrap()["data"]["id"], own.to_string());
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Ghi một lần giao event hỏng hẳn của khách `tenant` cho module nhận `subscriber`.
async fn dead_delivery(app: &TestApp, tenant: &TenantContext, subscriber: &str) -> Uuid {
    let id = Uuid::now_v7();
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
                "failed_at",
                "last_error",
                "created_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            tenant.id().as_uuid().into(),
            "demo".into(),
            Uuid::now_v7().into(),
            subscriber.into(),
            10i32.into(),
            now.into(),
            now.into(),
            "the subscriber failed".into(),
            now.into(),
        ])
        .to_owned();
    app.database().write().execute(&insert).await.unwrap();
    id
}

#[tokio::test]
async fn giao_event_hong_han_liet_ke_va_chay_lai_trong_khach() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let own = dead_delivery(&app, &app.default_tenant(), "audit").await;
        let other = dead_delivery(&app, &app.tenant("acme").await.unwrap(), "audit").await;

        let list = "/api/v1/kernel/dead-letter/events";
        let mine = app.get(list).token("ops").send().await.unwrap();
        assert_eq!(mine.status_code(), StatusCode::OK, "{}", mine.json());
        assert_eq!(ids(&mine.json()), [own.to_string()], "{}", mine.json());
        assert_eq!(mine.json()["data"][0]["subscriber"], "audit");
        let filtered =
            app.get(&format!("{list}?subscriber=notes")).token("ops").send().await.unwrap();
        assert!(ids(&filtered.json()).is_empty());
        let denied = app.get(list).token("clerk").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        let mcp = app.mcp("ops").await.unwrap();
        let listed = mcp
            .call_tool(tool("kernel.list_dead_event_deliveries", json!({"module": "demo"})))
            .await
            .unwrap();
        assert_eq!(ids(&listed.structured_content.unwrap()), [own.to_string()]);

        let foreign = app
            .post(&format!("/api/v1/kernel/dead-letter/events/{own}/retry"))
            .token("acme_ops")
            .header("autoxide-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(
            (foreign.status_code(), foreign.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("kernel.dead_delivery_not_found"))
        );

        // Chỉ có `kernel.jobs.manage`: lần giao event không có người yêu cầu, nên không thấy — 404.
        let blind = app
            .post(&format!("/api/v1/kernel/dead-letter/events/{own}/retry"))
            .token("manager")
            .send()
            .await
            .unwrap();
        assert_eq!(
            (blind.status_code(), blind.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("kernel.dead_delivery_not_found"))
        );

        // Hai lần chạy lại cùng lúc: đúng một lần thành công, lần kia 404.
        let retry = format!("/api/v1/kernel/dead-letter/events/{own}/retry");
        let (first, second) = tokio::join!(
            app.post(&retry).token("ops").send(),
            app.post(&retry).token("ops").send()
        );
        let mut answers = [first.unwrap(), second.unwrap()];
        answers.sort_by_key(|answer| answer.status_code());
        assert_eq!(answers[0].status_code(), StatusCode::OK, "{}", answers[0].json());
        assert_eq!(answers[0].json()["data"]["attempts"], 0);
        assert_eq!(answers[0].json()["data"]["failed_at"], Value::Null);
        assert_eq!(answers[1].json()["code"], "kernel.dead_delivery_not_found");
        assert!(ids(&app.get(list).token("ops").send().await.unwrap().json()).is_empty());
        let theirs =
            app.get(list).token("acme_ops").header("autoxide-tenant", "acme").send().await.unwrap();
        assert_eq!(ids(&theirs.json()), [other.to_string()], "lần giao của khách khác còn nguyên");

        let gone = mcp
            .call_tool(tool("kernel.retry_dead_event_delivery", json!({"id": own})))
            .await
            .unwrap();
        assert_eq!(gone.structured_content.unwrap()["code"], "kernel.dead_delivery_not_found");

        // Chạy lại qua MCP một lần giao hỏng khác: như REST.
        let later = dead_delivery(&app, &app.default_tenant(), "notes").await;
        let redelivered = mcp
            .call_tool(tool("kernel.retry_dead_event_delivery", json!({"id": later})))
            .await
            .unwrap();
        assert_eq!(redelivered.is_error, Some(false), "{redelivered:?}");
        let redelivered = redelivered.structured_content.unwrap();
        assert_eq!(redelivered["data"]["id"], later.to_string(), "{redelivered}");
        assert_eq!(redelivered["data"]["failed_at"], Value::Null);
        assert!(ids(&app.get(list).token("ops").send().await.unwrap().json()).is_empty());
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Job ẩn khỏi nhân sự của khách (`EnqueueOptions::hidden`, vd thư mà người gửi giấu người nhận): hỏng hẳn thì không
/// có trong danh sách dead-letter (REST lẫn MCP) của người giữ `kernel.jobs.read`, chạy lại theo id trả 404 như job
/// không có; job thường cạnh nó vẫn thấy.
#[tokio::test]
async fn job_an_khong_hien_o_dead_letter_cua_khach() {
    TestDatabase::run(async |test| {
        let (app, jobs) = app(test).await;
        let tenant = app.default_tenant();
        let shown = failing_job(&jobs, &tenant).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let hidden = jobs
            .enqueue(
                &transaction,
                &tenant,
                &Boom,
                EnqueueOptions::default().max_attempts(1).hidden(),
            )
            .await
            .unwrap()
            .unwrap();
        transaction.commit().await.unwrap();
        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}

        let list = app.get("/api/v1/kernel/dead-letter/jobs?module=demo").token("ops").send().await;
        let list = list.unwrap().json();
        assert_eq!(ids(&list), [shown.to_string()], "{list}");
        let mcp = app.mcp("ops").await.unwrap();
        let listed =
            mcp.call_tool(tool("kernel.list_dead_jobs", json!({"module": "demo"}))).await.unwrap();
        assert_eq!(ids(&listed.structured_content.unwrap()), [shown.to_string()]);
        let retry = app
            .post(&format!("/api/v1/kernel/dead-letter/jobs/demo/{hidden}/retry"))
            .token("ops")
            .send()
            .await
            .unwrap();
        assert_eq!(retry.status_code(), StatusCode::NOT_FOUND, "{}", retry.json());
    })
    .await
    .unwrap();
}
