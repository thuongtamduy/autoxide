//! Việc hẹn giờ chạy thay người dùng (như lịch đăng bài 8h sáng mai), dùng hai khả năng kernel cho module:
//!
//! - đồng hồ của test (`TestApp::clock`): job hẹn `run_at` 10 phút sau chưa chạy tới khi đồng hồ được dời đủ 10 phút —
//!   không chờ, không so giờ thật; handler HTTP, service và job cùng đọc đồng hồ đó;
//! - kiểm lại người đã hẹn lúc job chạy (`StartContext::recheck` + `PrincipalSnapshot::recheck`): còn quyền thì chạy,
//!   gỡ permission / thu hồi key / xoá tài khoản thì lỗi có `code` ổn định.
//!
//! Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal, PrincipalSnapshot, Recheck, Rights};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const PUBLISH: Permission = Permission::new("planner.publish", "Publish posts.");

const ADA: u128 = 2;
const KEY: Uuid = Uuid::from_u128(0x4e7);

/// Job đăng bài: mang bản chụp người đã hẹn.
#[derive(Serialize, Deserialize)]
struct PublishPost {
    by: PrincipalSnapshot,
}

impl Job for PublishPost {
    const KIND: &'static str = "planner.publish";
}

/// Kết quả mỗi lần job chạy: giờ chạy, và người đăng (ID) hay `code` của lỗi kiểm lại.
type Outcomes = Arc<Mutex<Vec<(Timestamp, Result<Uuid, String>)>>>;

struct Publisher {
    recheck: Recheck,
    outcomes: Outcomes,
}

#[async_trait::async_trait]
impl JobHandler for Publisher {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref().unwrap();
        let post: PublishPost = serde_json::from_value(job.payload.clone()).unwrap();
        let outcome =
            match post.by.recheck(tenant, &self.recheck, Rights::Acting, &[&PUBLISH]).await {
                Ok(principal) => Ok(principal.user_id()),
                Err(error) => Err(error.code().to_owned()),
            };
        self.outcomes.lock().unwrap().push((Timestamp::now(), outcome));
        Ok(())
    }
}

struct Planner(Outcomes);

impl Module for Planner {
    fn manifest(&self) -> Manifest {
        Manifest::new("planner", "").permissions([PUBLISH]).migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_jobs",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "planner",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "planner",
                        &[autoxide_kernel::migration::HelperTable::Jobs],
                    );
                },
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let publisher = Publisher { recheck: context.recheck(), outcomes: self.0.clone() };
        context.job(JobRegistration::new(PublishPost::KIND, Arc::new(publisher)))?;
        context.routes(autoxide_kernel::routes![clock_now])
    }
}

/// The server's current time.
#[autoxide_kernel::http::endpoint(
    get,
    path = "/now",
    public,
    responses((status = 200, description = "The current time, RFC 3339.", body = Data<String>))
)]
async fn clock_now() -> Data<String> {
    Data { data: Timestamp::now().to_string() }
}

async fn app(test: &TestDatabase) -> (TestApp, Outcomes) {
    let outcomes = Outcomes::default();
    let app = TestApp::builder(test)
        .module(Planner(outcomes.clone()))
        .tenant("acme")
        .user_in("acme", "ada", ADA, &["planner.publish"])
        // Job kiểm lại người đã hẹn qua bộ xác thực: test đổi người dùng giữa chừng.
        .publish_users()
        .build()
        .await
        .unwrap();
    (app, outcomes)
}

/// 08:00 ngày cố định: test không phụ thuộc giờ thật.
fn eight_am() -> Timestamp {
    Timestamp::from_utc(2030, 3, 4, 8, 0, 0).unwrap()
}

/// Hẹn đăng bài 10 phút sau (theo đồng hồ của test), thay `by`.
async fn schedule(app: &TestApp, by: &Principal) {
    let tenant = app.tenant("acme").await.unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    let options = EnqueueOptions::default().run_at(Timestamp::now() + Duration::from_mins(10));
    let post = PublishPost { by: by.snapshot() };
    JobQueue::new("planner").enqueue(&transaction, &tenant, &post, options).await.unwrap();
    transaction.commit().await.unwrap();
}

fn ada(tenant: autoxide_kernel::tenancy::TenantId) -> Principal {
    Principal::new(Uuid::from_u128(ADA), [PUBLISH.name().to_owned()]).in_tenant(tenant)
}

/// Job hẹn 10 phút chỉ chạy khi đồng hồ của test qua mốc đó (job định kỳ của kernel cũng chạy theo đồng hồ đó, nên
/// đếm lần đăng bài chứ không đếm số job); job, handler HTTP và test đọc cùng một đồng hồ.
#[tokio::test]
async fn job_hen_gio_chay_khi_dong_ho_qua_moc() {
    TestDatabase::run(async |test| {
        let (app, outcomes) = app(test).await;
        app.clock().set(eight_am());
        assert_eq!(Timestamp::now(), eight_am(), "test đọc đồng hồ của nó");
        let answer = app.get("/api/v1/planner/now").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"], eight_am().to_string(), "handler đọc cùng đồng hồ");

        let tenant = app.tenant("acme").await.unwrap();
        schedule(&app, &ada(tenant.id())).await;
        app.clock().advance(Duration::from_mins(9));
        app.run_jobs().await.unwrap();
        assert!(outcomes.lock().unwrap().is_empty(), "chưa tới giờ hẹn");
        app.clock().advance(Duration::from_mins(1));
        app.run_jobs().await.unwrap();
        let outcomes = outcomes.lock().unwrap().clone();
        assert_eq!(outcomes, [(eight_am() + Duration::from_mins(10), Ok(Uuid::from_u128(ADA)))]);
    })
    .await
    .unwrap();
}

/// Lúc job chạy, người đã hẹn bị gỡ permission / thu hồi API key / xoá tài khoản: kiểm lại trả lỗi với `code` ổn
/// định, không đăng thay họ.
#[tokio::test]
async fn kiem_lai_nguoi_hen_luc_job_chay() {
    TestDatabase::run(async |test| {
        let (app, outcomes) = app(test).await;
        app.clock().set(eight_am());
        let tenant = app.tenant("acme").await.unwrap();
        let users = app.users().clone();
        let run = async |by: Principal, change: &dyn Fn()| {
            schedule(&app, &by).await;
            change();
            let before = outcomes.lock().unwrap().len();
            app.clock().advance(Duration::from_mins(10));
            app.run_jobs().await.unwrap();
            let outcomes = outcomes.lock().unwrap();
            assert_eq!(outcomes.len(), before + 1, "đúng một lần đăng");
            outcomes.last().unwrap().1.clone()
        };

        // Gỡ permission sau khi hẹn.
        let demoted = || {
            users.set("ada", Principal::new(Uuid::from_u128(ADA), Vec::<String>::new()));
        };
        assert_eq!(run(ada(tenant.id()), &demoted).await, Err("permission_revoked".to_owned()));

        // Hẹn bằng API key, key bị thu hồi.
        users.set("ada", ada(tenant.id()));
        let by_key = ada(tenant.id()).via_api_key(KEY);
        assert_eq!(run(by_key, &|| users.revoke(KEY)).await, Err("credential_revoked".to_owned()));

        // Tài khoản bị xoá (hay khoá).
        assert_eq!(
            run(ada(tenant.id()), &|| users.remove("ada")).await,
            Err("actor_revoked".to_owned())
        );

        // Còn quyền: chạy với người đó.
        users.set("ada", ada(tenant.id()));
        assert_eq!(run(ada(tenant.id()), &|| {}).await, Ok(Uuid::from_u128(ADA)));
    })
    .await
    .unwrap();
}
