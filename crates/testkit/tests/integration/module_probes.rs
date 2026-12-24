//! Đồ thử ổn định cho test của module: tên miền gắn nút, gói chỉ đọc, giao event tay, sổ dữ liệu cá nhân, job hẹn giờ
//! và job định kỳ theo đồng hồ giả. Chỉ dùng API ổn định của kernel và testkit (module ngoài không cần `unstable`).

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, Schedule,
};
use autoxide_kernel::migration::{HelperTable, Migration, Plan, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{PersonalData, Subject, SubjectData};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::{OrgId, RequestDomain, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakePlans, TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Những gì module thử đã thấy: tên event nhận được, và nhãn của mỗi job đã chạy.
#[derive(Clone, Default)]
struct Seen {
    events: Arc<Mutex<Vec<String>>>,
    jobs: Arc<Mutex<Vec<String>>>,
}

#[derive(Serialize, Deserialize)]
struct Remind {
    label: String,
}

impl Job for Remind {
    const KIND: &'static str = "diary.remind";
}

#[autoxide_kernel::async_trait]
impl EventHandler for Seen {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.events.lock().unwrap().push(event.name.clone());
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Seen {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let label = job.payload.get("label").and_then(Value::as_str).unwrap_or("sweep");
        self.jobs.lock().unwrap().push(label.to_owned());
        Ok(())
    }
}

/// Phần dữ liệu cá nhân rỗng: test chỉ hỏi module có đăng ký hay không.
struct Nothing;

#[autoxide_kernel::async_trait]
impl PersonalData for Nothing {
    async fn export(&self, _: &TenantContext, _: Uuid) -> Result<Value, Error> {
        Ok(Value::Null)
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for Nothing {
    async fn export(&self, _: &TenantContext, _: &Subject) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    async fn erase(&self, _: &TenantContext, _: &Subject) -> Result<(), Error> {
        Ok(())
    }
}

struct CreateJobs;

impl Migration for CreateJobs {
    fn name(&self) -> &'static str {
        "m0001_create_jobs"
    }

    fn up(&self, plan: &mut Plan) {
        helper_tables(plan, "diary", &[HelperTable::Jobs]);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "diary", &[HelperTable::Jobs]);
    }
}

struct Diary(Seen);

impl Module for Diary {
    fn manifest(&self) -> Manifest {
        Manifest::new("diary", "").migrations(|| vec![Box::new(CreateJobs)]).schedules([
            Schedule::new("diary.sweep", "diary.sweep", std::time::Duration::from_secs(3600)),
        ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let seen = Arc::new(self.0.clone());
        context.job(JobRegistration::new(Remind::KIND, seen.clone()))?;
        context.job(JobRegistration::new("diary.sweep", seen.clone()))?;
        context.subscribe(Subscription::new(Subscription::ALL, seen))?;
        context.contribute::<dyn PersonalData>(Arc::new(Nothing))?;
        context.contribute::<dyn SubjectData>(Arc::new(Nothing))?;
        context.routes(autoxide_kernel::routes![write_entry, unit_of_domain])
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(Nothing))?;
        context.subject_data(Arc::new(Nothing))
    }
}

/// Write an entry.
#[autoxide_kernel::http::endpoint(
    post,
    path = "/entries",
    signed_in,
    responses((status = 200, description = "Written.", body = Data<bool>))
)]
async fn write_entry(_principal: Principal, _tenant: TenantContext) -> Data<bool> {
    Data { data: true }
}

/// The unit of the request's domain.
#[autoxide_kernel::http::endpoint(
    get,
    path = "/unit",
    public,
    responses((status = 200, description = "Unit id, if the domain has one.", body = Data<Option<String>>))
)]
async fn unit_of_domain(_tenant: TenantContext, domain: RequestDomain) -> Data<Option<String>> {
    Data { data: domain.org().map(|org| org.as_uuid().to_string()) }
}

#[tokio::test]
async fn ten_mien_gan_nut_va_giao_event_tay() {
    TestDatabase::run(async |test| {
        let seen = Seen::default();
        let north = OrgId::from_uuid(Uuid::from_u128(0x7001));
        let app = TestApp::builder(test)
            .module(Diary(seen.clone()))
            .tenant("acme")
            .domain("acme", "shop.test")
            .domain_on("acme", "north.shop.test", north)
            .build()
            .await
            .unwrap();

        for (host, unit) in
            [("north.shop.test", Some(north.as_uuid().to_string())), ("shop.test", None)]
        {
            let answer = app.get("/api/v1/diary/unit").host(host).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"], serde_json::json!(unit), "{host}");
        }

        // Dựng app đã ghi event (thêm, xác minh tên miền); không có worker nền nên chưa ai nhận.
        assert!(seen.events.lock().unwrap().is_empty());
        assert!(app.deliver_events().await.unwrap() > 0);
        while app.deliver_events().await.unwrap() > 0 {}
        let events = seen.events.lock().unwrap().clone();
        assert!(events.iter().any(|name| name == "kernel.domain_verified"), "{events:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_chi_doc_chan_lenh_ghi_cua_dung_khach_do() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = TestApp::builder(test)
            .module(Diary(Seen::default()))
            .tenant("acme")
            .tenant("other")
            .user_in("acme", "ada", 1, &[])
            .user_in("other", "bob", 2, &[])
            .plans(&plans)
            .build()
            .await
            .unwrap();
        let write = async |token: &str| {
            let answer = app.post("/api/v1/diary/entries").token(token).send().await.unwrap();
            (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
        };
        let acme = app.tenant("acme").await.unwrap().id();

        assert_eq!(write("ada").await, (StatusCode::OK, None));
        plans.set_read_only(acme, true);
        let refused = (StatusCode::FORBIDDEN, Some("tenant_read_only".to_owned()));
        assert_eq!(write("ada").await, refused);
        assert_eq!(write("bob").await, (StatusCode::OK, None), "khách khác không bị chặn");
        plans.set_read_only(acme, false);
        assert_eq!(write("ada").await, (StatusCode::OK, None));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_du_lieu_ca_nhan_liet_ke_duoc_ca_khi_module_tat() {
    TestDatabase::run(async |test| {
        let on = TestApp::builder(test).module(Diary(Seen::default())).build().await.unwrap();
        assert!(on.personal_data_modules().unwrap().contains(&"diary"));
        assert!(on.subject_data_modules().unwrap().contains(&"diary"));

        let off =
            TestApp::builder(test).module_turned_off(Diary(Seen::default())).build().await.unwrap();
        assert!(off.personal_data_modules().unwrap().contains(&"diary"));
        assert!(off.subject_data_modules().unwrap().contains(&"diary"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_hen_gio_va_job_dinh_ky_chay_theo_dong_ho_gia() {
    TestDatabase::run(async |test| {
        let seen = Seen::default();
        let app = TestApp::builder(test).module(Diary(seen.clone())).build().await.unwrap();
        // Một lượt `run_jobs` chạy nhiều nhất một job mỗi module: lặp tới khi hết.
        let drain = async || {
            while app.run_jobs().await.unwrap() > 0 {}
            std::mem::take(&mut *seen.jobs.lock().unwrap())
        };
        app.clock().set(Timestamp::from_utc(2030, 3, 4, 8, 0, 0).unwrap());
        assert_eq!(drain().await, ["sweep"], "lịch mỗi giờ: ô 08:00");

        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let at = Timestamp::now() + Duration::from_days(2);
        let job = Remind { label: "remind".to_owned() };
        let options = EnqueueOptions::default().run_at(at);
        JobQueue::new("diary").enqueue(&transaction, &tenant, &job, options).await.unwrap();
        transaction.commit().await.unwrap();

        assert!(drain().await.is_empty(), "chưa sang ô giờ mới, job hẹn chưa tới giờ");
        app.clock().advance(Duration::from_hours(1));
        assert_eq!(drain().await, ["sweep"]);
        app.clock().advance(Duration::from_days(2));
        let mut ran = drain().await;
        ran.sort();
        assert_eq!(ran, ["remind", "sweep"]);
    })
    .await
    .unwrap();
}
