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
    use sea_orm::sea_query::ExprTrait as _;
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
        // Cả hai đã hỏng hẳn thật (người vận hành thấy cả hai: `autoxide jobs failed`).
        let failed: Vec<Uuid> = worker
            .list("demo", autoxide_kernel::job::JobStatus::Failed, 10)
            .await
            .unwrap()
            .into_iter()
            .map(|job| job.id)
            .collect();
        assert!(failed.contains(&shown) && failed.contains(&hidden), "{failed:?}");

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

        // Người vận hành chạy lại qua CLI (`autoxide jobs retry`): job thường ghi `kernel.job_retried` vào outbox của
        // khách, job ẩn thì không (audit / webhook của khách không thấy dấu vết của nó).
        worker.retry("demo", shown).await.unwrap();
        worker.retry("demo", hidden).await.unwrap();
        let retried = |id: Uuid| {
            let app = &app;
            async move {
                let select = Query::select()
                    .expr(sea_orm::sea_query::Expr::cust("COUNT(*)"))
                    .from(Alias::new("kernel_events"))
                    .and_where(
                        sea_orm::sea_query::Expr::col(Alias::new("name")).eq("kernel.job_retried"),
                    )
                    .and_where(
                        sea_orm::sea_query::Expr::col(Alias::new("subject"))
                            .eq(format!("kernel.job:{id}")),
                    )
                    .to_owned();
                let row = app.database().write().query_one(&select).await.unwrap().unwrap();
                row.try_get_by_index::<i64>(0).unwrap()
            }
        };
        assert_eq!(retried(shown).await, 1);
        assert_eq!(retried(hidden).await, 0);
    })
    .await
    .unwrap();
}

#[derive(Debug, Serialize, Deserialize)]
struct Redone;

impl Job for Redone {
    const KIND: &'static str = "redo.work";
}

/// Module bỏ rồi tạo lại bảng job ở migration sau (cách làm hợp lệ): bước bảng phụ `h0003_jobs_hidden` chỉ chạy sau lần
/// tạo đầu, bảng mới không có cột `hidden`.
struct Redo(Arc<Mutex<Option<JobQueue>>>);

impl Module for Redo {
    fn manifest(&self) -> Manifest {
        let jobs = || [autoxide_kernel::migration::HelperTable::Jobs];
        Manifest::new("redo", "").migrations(move || {
            vec![
                autoxide_testkit::migration(
                    "m0001_create_jobs",
                    move |plan| autoxide_kernel::migration::helper_tables(plan, "redo", &jobs()),
                    move |plan| {
                        autoxide_kernel::migration::drop_helper_tables(plan, "redo", &jobs())
                    },
                ),
                autoxide_testkit::migration(
                    "m0002_drop_jobs",
                    move |plan| {
                        autoxide_kernel::migration::drop_helper_tables(plan, "redo", &jobs())
                    },
                    move |plan| autoxide_kernel::migration::helper_tables(plan, "redo", &jobs()),
                ),
                autoxide_testkit::migration(
                    "m0003_create_jobs_again",
                    move |plan| autoxide_kernel::migration::helper_tables(plan, "redo", &jobs()),
                    move |plan| {
                        autoxide_kernel::migration::drop_helper_tables(plan, "redo", &jobs())
                    },
                ),
            ]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<JobQueue>()?);
        context.job(JobRegistration::new(Redone::KIND, Arc::new(Explodes)))?;
        Ok(())
    }
}

/// Bảng job không có cột `hidden` (tạo lại sau bước bảng phụ): job thường vẫn xếp, hỏng, liệt kê và chạy lại được như
/// trước; job ẩn bị từ chối (không lặng lẽ thành job khách thấy được).
#[tokio::test]
async fn bang_job_tao_lai_khong_co_cot_an_van_chay() {
    TestDatabase::run(async |test| {
        let queue = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read", "kernel.jobs.manage"])
            .module(Redo(queue.clone()))
            .build()
            .await
            .unwrap();
        let jobs = queue.lock().unwrap().clone().unwrap();
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let shown = jobs
            .enqueue(&transaction, &tenant, &Redone, EnqueueOptions::default().max_attempts(1))
            .await
            .unwrap()
            .unwrap();
        let refused = jobs
            .enqueue(&transaction, &tenant, &Redone, EnqueueOptions::default().hidden())
            .await
            .unwrap_err();
        assert!(format!("{refused:?}").contains("hidden"), "{refused:?}");
        transaction.commit().await.unwrap();
        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}

        let list = app.get("/api/v1/kernel/dead-letter/jobs?module=redo").token("ops").send().await;
        let list = list.unwrap();
        assert_eq!(list.status_code(), StatusCode::OK, "{}", list.json());
        assert_eq!(ids(&list.json()), [shown.to_string()]);
        let retry = app
            .post(&format!("/api/v1/kernel/dead-letter/jobs/redo/{shown}/retry"))
            .token("ops")
            .send()
            .await
            .unwrap();
        assert_eq!(retry.status_code(), StatusCode::OK, "{}", retry.json());

        // Cột có ở database mà sổ đọc lúc khởi động không có (bản sao đọc trễ lúc khởi động…): nơi lọc hỏi lại database
        // — không bao giờ coi "không có trong sổ" là "không có job ẩn". Dòng ẩn chèn tay, trước khi có gì ghi sổ bảng này.
        app.database()
            .write()
            .execute_unprepared("ALTER TABLE redo_jobs ADD COLUMN hidden BOOLEAN NULL")
            .await
            .unwrap();
        let planted = Uuid::now_v7();
        let now = Timestamp::now();
        let insert = Query::insert()
            .into_table(Alias::new("redo_jobs"))
            .columns(
                [
                    "tenant_id",
                    "id",
                    "kind",
                    "payload",
                    "run_at",
                    "attempts",
                    "max_attempts",
                    "failed_at",
                    "created_at",
                    "hidden",
                ]
                .map(Alias::new),
            )
            .values_panic([
                tenant.id().as_uuid().into(),
                planted.into(),
                Redone::KIND.into(),
                "null".into(),
                now.into(),
                1.into(),
                1.into(),
                now.into(),
                now.into(),
                true.into(),
            ])
            .to_owned();
        app.database().write().execute(&insert).await.unwrap();
        let list = app.get("/api/v1/kernel/dead-letter/jobs?module=redo").token("ops").send().await;
        let list = list.unwrap().json();
        assert!(!ids(&list).contains(&planted.to_string()), "{list}");
        let retry = app
            .post(&format!("/api/v1/kernel/dead-letter/jobs/redo/{planted}/retry"))
            .token("ops")
            .send()
            .await
            .unwrap();
        assert_eq!(retry.status_code(), StatusCode::NOT_FOUND, "{}", retry.json());
        // Nơi xếp hỏi database qua chính transaction: giờ bảng có cột, job ẩn xếp được.
        let transaction = tenant.db().begin_write().await.unwrap();
        jobs.enqueue(&transaction, &tenant, &Redone, EnqueueOptions::default().hidden())
            .await
            .unwrap()
            .unwrap();
        transaction.commit().await.unwrap();
    })
    .await
    .unwrap();
}

/// Cột `hidden` của dòng theo khoá `key` (một dòng mỗi khoá trong khách).
async fn hidden_of(app: &TestApp, key: &str) -> Vec<Option<bool>> {
    use sea_orm::sea_query::ExprTrait as _;
    let select = Query::select()
        .column(Alias::new("hidden"))
        .from(Alias::new("demo_jobs"))
        .and_where(sea_orm::sea_query::Expr::col(Alias::new("unique_key")).eq(key))
        .to_owned();
    app.database()
        .write()
        .query_all(&select)
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get::<Option<bool>>("", "hidden").unwrap())
        .collect()
}

/// `unique_while_pending` dựng lại dòng cũ: job ẩn thay dòng của job thường đã hỏng thì dòng thành ẩn; hai lần xếp job
/// ẩn cùng khoá đồng thời ra đúng một dòng, ẩn; job thường thay dòng của job ẩn đã hỏng thì dòng giữ ẩn (ẩn thừa, không
/// lộ — doc `EnqueueOptions::hidden`).
#[tokio::test(flavor = "multi_thread")]
async fn dung_lai_dong_cu_dat_lai_cot_an() {
    TestDatabase::run(async |test| {
        let (app, jobs) = app(test).await;
        let tenant = app.default_tenant();
        let worker = app.modules().worker(1).unwrap();
        let enqueue = async |options: EnqueueOptions| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let id = jobs.enqueue(&transaction, &tenant, &Boom, options).await.unwrap();
            transaction.commit().await.unwrap();
            id
        };

        enqueue(EnqueueOptions::default().max_attempts(1).unique_while_pending("k1")).await;
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(hidden_of(&app, "k1").await, [None]);
        enqueue(EnqueueOptions::default().unique_while_pending("k1").hidden()).await.unwrap();
        assert_eq!(hidden_of(&app, "k1").await, [Some(true)], "the hidden job took over the row");

        let mut both = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let (tenant, jobs) = (tenant.clone(), jobs.clone());
            both.spawn(async move {
                let transaction = tenant.db().begin_write().await.unwrap();
                let options = EnqueueOptions::default().unique_while_pending("k2").hidden();
                let id = jobs.enqueue(&transaction, &tenant, &Boom, options).await.unwrap();
                transaction.commit().await.unwrap();
                id
            });
        }
        let queued: Vec<Option<Uuid>> = both.join_all().await;
        assert_eq!(queued.iter().filter(|id| id.is_some()).count(), 1, "{queued:?}");
        assert_eq!(hidden_of(&app, "k2").await, [Some(true)]);

        enqueue(EnqueueOptions::default().max_attempts(1).unique_while_pending("k3").hidden())
            .await;
        while worker.run_once().await.unwrap() > 0 {}
        enqueue(EnqueueOptions::default().unique_while_pending("k3")).await.unwrap();
        assert_eq!(
            hidden_of(&app, "k3").await,
            [Some(true)],
            "an ordinary job leaves the row hidden"
        );
    })
    .await
    .unwrap();
}
