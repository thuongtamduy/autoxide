//! Lịch chạy theo từng khách (`Schedule::for_each_tenant`): mỗi khách đang hoạt động đúng một job mỗi lượt, trên database
//! của chính khách, dù mấy worker cùng chạy, chạy lại giữa chừng, khách đang dời, hay máy chủ nghỉ qua giờ hẹn. Giờ
//! trong ngày và giờ mùa hè kiểm ở `job/schedule.rs`. Chạy trên cả SQLite và Postgres, bằng đồng hồ giả.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, NO_TENANT, TenantMoves};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::dormant::placement;

const KIND: &str = "shop.close_day";
const JOBS: &str = "shop_jobs";

/// Một lần chạy: khách, và job có nằm trên database của khách không.
type Run = (Option<TenantId>, bool);

/// Mọi lần chạy.
#[derive(Clone, Default)]
struct Ran(Arc<Mutex<Vec<Run>>>);

impl Ran {
    /// Số lần chạy của từng khách từ lần hỏi trước, và không lần nào sai database.
    fn take(&self) -> BTreeMap<TenantId, usize> {
        let mut counts = BTreeMap::new();
        for (tenant, own_database) in std::mem::take(&mut *self.0.lock().unwrap()) {
            assert!(own_database, "the job runs on its tenant's database");
            *counts.entry(tenant.expect("each job has a tenant")).or_default() += 1;
        }
        counts
    }
}

#[async_trait::async_trait]
impl JobHandler for Ran {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        // Dòng của job nằm ở database mà khách đang dùng.
        let own = match tenant {
            None => true,
            Some(tenant) => {
                let row = Query::select()
                    .column(Alias::new("id"))
                    .from(Alias::new(JOBS))
                    .and_where(Expr::col(Alias::new("id")).eq(job.id))
                    .to_owned();
                tenant.database().write().query_one(&row).await?.is_some()
            }
        };
        self.0.lock().unwrap().push((tenant.map(|tenant| tenant.id()), own));
        Ok(())
    }
}

/// Mỗi khách một job lúc 0 giờ Việt Nam.
fn midnight() -> Schedule {
    Schedule::daily("shop.close", KIND, "00:00", "Asia/Ho_Chi_Minh").for_each_tenant()
}

struct Shop {
    ran: Ran,
    schedule: Schedule,
    while_read_only: bool,
}

impl Shop {
    fn new(ran: &Ran, schedule: Schedule) -> Self {
        Shop { ran: ran.clone(), schedule, while_read_only: false }
    }

    fn job(&self) -> JobRegistration {
        let job = JobRegistration::new(KIND, Arc::new(self.ran.clone()));
        if self.while_read_only { job.allowed_while_read_only() } else { job }
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| helper_tables(plan, "shop", &[HelperTable::Jobs]),
                    |plan| drop_helper_tables(plan, "shop", &[HelperTable::Jobs]),
                )]
            })
            .schedules([self.schedule.clone()])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.job(self.job())
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.retention_job(self.job())
    }
}

fn at(raw: &str) -> Timestamp {
    raw.parse().unwrap()
}

/// 12 giờ trưa 10/01/2027 ở Việt Nam: khách của app được tạo lúc này, giữa lượt của ngày 10.
const NOON: &str = "2027-01-10T05:00:00Z";
/// 0 giờ ngày 11/01/2027 ở Việt Nam.
const NEXT_MIDNIGHT: &str = "2027-01-10T17:00:00Z";

async fn app(test: &TestDatabase, ran: &Ran, schedule: Schedule) -> TestApp {
    test.clock().set(at(NOON));
    TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Shop::new(ran, schedule))
        .tenant("a")
        .tenant("b")
        .tenant_dedicated("far")
        .placement("spare")
        .build()
        .await
        .unwrap()
}

/// Chạy worker (một tiến trình mới, chưa nhớ gì) tới khi hết việc tới hạn.
async fn work(app: &TestApp) {
    let worker = app.modules().worker(50).unwrap();
    while worker.run_once().await.unwrap() > 0 {}
}

async fn id(app: &TestApp, slug: &str) -> TenantId {
    app.tenant(slug).await.unwrap().id()
}

fn once(tenants: &[TenantId]) -> BTreeMap<TenantId, usize> {
    tenants.iter().map(|tenant| (*tenant, 1)).collect()
}

/// Sửa thẳng một cột của khách trong sổ khách (thay cho bước của lượt dời / người vận hành).
async fn change(app: &TestApp, tenant: TenantId, column: &str, value: sea_orm::Value) {
    let update = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new(column), value)
        .and_where(Expr::col(Alias::new("id")).eq(tenant.as_uuid()))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
    app.registry().invalidate(tenant);
}

/// Job đang có trong hàng đợi của `shop` ở `database`: (khách, giờ chạy) của job khách, và số job trang.
async fn queued(database: &Database) -> (HashMap<TenantId, Vec<Timestamp>>, usize) {
    let select = Query::select().columns(["tenant_id", "run_at"]).from(Alias::new(JOBS)).to_owned();
    let (mut jobs, mut pages) = (HashMap::<TenantId, Vec<Timestamp>>::new(), 0);
    for row in database.write().query_all(&select).await.unwrap() {
        let tenant = TenantId::from_uuid(row.try_get("", "tenant_id").unwrap());
        if tenant == NO_TENANT {
            pages += 1;
        } else {
            jobs.entry(tenant).or_default().push(row.try_get("", "run_at").unwrap());
        }
    }
    (jobs, pages)
}

/// Đưa mọi job của cả database (các trang) về "chưa chạy", như tiến trình chết trước khi ghi kết quả, và trả lại
/// payload trang đầu (job xong thì payload bị xoá).
async fn replay_first_page(app: &TestApp, payload: &str) {
    let update = Query::update()
        .table(Alias::new(JOBS))
        .value(Alias::new("completed_at"), Option::<Timestamp>::None)
        .value(Alias::new("payload"), payload)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(NO_TENANT.as_uuid()))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
}

#[tokio::test]
async fn moi_khach_mot_job_moi_ngay_va_chay_bu_mot_lan() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = app(test, &ran, midnight()).await;
        let (a, b, far) = (id(&app, "a").await, id(&app, "b").await, id(&app, "far").await);
        change(&app, DEFAULT_TENANT, "created_at", at("2027-01-01T00:00:00Z").into()).await;

        // Lượt ngày 10 đã qua giờ khi máy chủ khởi động: chạy bù cho khách có từ trước; khách tạo giữa ngày chờ lượt sau.
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT]));
        test.clock().set(at("2027-01-10T16:59:59Z"));
        work(&app).await;
        assert_eq!(ran.take(), once(&[]));

        // Đúng 0 giờ Việt Nam: mỗi khách một job, khách có database riêng thì ở database đó.
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        let everyone = once(&[DEFAULT_TENANT, a, b, far]);
        assert_eq!(ran.take(), everyone);
        // Worker khởi động lại, và cả ngày trôi qua: không thêm lần nào.
        for hour in [1, 12, 23] {
            test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(hour));
            work(&app).await;
        }
        assert_eq!(ran.take(), once(&[]));

        // Máy chủ nghỉ ba ngày: chạy bù một lần, không phải ba; rồi lượt kế như thường.
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(24 * 3 + 9));
        work(&app).await;
        assert_eq!(ran.take(), everyone);
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(24 * 4));
        work(&app).await;
        assert_eq!(ran.take(), everyone);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhieu_worker_cung_luc_van_dung_mot_job() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = app(test, &ran, midnight()).await;
        test.clock().set(at(NEXT_MIDNIGHT));
        // Năm "tiến trình": mỗi worker một bộ nhớ lượt riêng, chạy xen kẽ nhau.
        let workers: Vec<_> = (0..5).map(|_| app.modules().worker(3).unwrap()).collect();
        for _ in 0..8 {
            for result in
                futures_util::future::join_all(workers.iter().map(|one| one.run_once())).await
            {
                result.unwrap();
            }
        }
        work(&app).await;
        let counts = ran.take();
        assert_eq!(counts.len(), 4, "{counts:?}");
        assert!(counts.values().all(|count| *count == 1), "{counts:?}");
    })
    .await
    .unwrap();
}

/// Khách `active` ghi thẳng vào sổ, tạo lúc `created`.
async fn add_tenants(app: &TestApp, count: usize, created: Timestamp) {
    let template = app.tenant("a").await.unwrap();
    let mut insert = Query::insert();
    insert.into_table(Alias::new("kernel_tenants")).columns(
        ["id", "slug", "name", "status", "placement_id", "created_at", "updated_at", "path"]
            .map(Alias::new),
    );
    for _ in 0..count {
        let id = Uuid::now_v7();
        insert.values_panic([
            id.into(),
            format!("t{}", id.simple()).into(),
            "T".into(),
            "active".into(),
            template.placement().as_uuid().into(),
            created.into(),
            created.into(),
            id.simple().to_string().into(),
        ]);
    }
    app.database().write().execute(&insert).await.unwrap();
}

#[tokio::test]
async fn nhieu_khach_xep_theo_trang_va_chay_lai_khong_trung() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = app(test, &ran, midnight()).await;
        add_tenants(&app, 450, at(NOON)).await;
        test.clock().set(at(NEXT_MIDNIGHT));
        // Hai worker cùng xếp và chạy: khoảng 450 khách, trang 200.
        let workers = [app.modules().worker(300).unwrap(), app.modules().worker(300).unwrap()];
        for _ in 0..8 {
            let (one, two) = tokio::join!(workers[0].run_once(), workers[1].run_once());
            one.unwrap();
            two.unwrap();
        }
        work(&app).await;
        let counts = ran.take();
        assert_eq!(counts.len(), 454, "450 tenants, `a`, `b`, `far` and the platform");
        assert!(counts.values().all(|count| *count == 1));
        let (jobs, pages) = queued(app.database()).await;
        assert_eq!(jobs.len(), 453, "`far` has its own database");
        assert_eq!(pages, 3, "pages of 200 tenants");

        // Trang đầu chạy lại (tiến trình chết trước khi ghi kết quả): không khách nào có job thứ hai.
        let first = serde_json::json!({"$each_tenant": {
            "schedule": "shop.close", "turn": "2027-01-11", "after": null,
            "at": at(NEXT_MIDNIGHT).as_unix_seconds(),
            "until": (at(NEXT_MIDNIGHT) + Span::from_hours(24)).as_unix_seconds(),
        }});
        replay_first_page(&app, &first.to_string()).await;
        work(&app).await;
        assert!(ran.take().is_empty());
        let (jobs, _) = queued(app.database()).await;
        assert!(jobs.values().all(|times| times.len() == 1));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_dang_chuyen_nhan_khi_xong_khach_khoa_thi_bo_qua() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = app(test, &ran, midnight()).await;
        let (a, b, far) = (id(&app, "a").await, id(&app, "b").await, id(&app, "far").await);
        let spare = placement(&app, "spare").await;
        let row = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("name")).eq("spare"))
            .to_owned();
        let row = app.database().write().query_one(&row).await.unwrap().unwrap();
        let spare_id: Uuid = row.try_get("", "id").unwrap();

        change(&app, a, "status", "moving".into()).await;
        change(&app, b, "status", "suspended".into()).await;
        // Placement của `far` đang chờ migration.
        let schema = |state: &'static str| {
            Query::update()
                .table(Alias::new("kernel_placements"))
                .value(Alias::new("schema_state"), state)
                .and_where(Expr::col(Alias::new("name")).eq("far"))
                .to_owned()
        };
        app.database().write().execute(&schema("behind")).await.unwrap();
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT]));

        // `a` dời xong sang placement khác, `far` nâng xong: nhận job của chính lượt đó ở lần hỏi lại, một lần.
        change(&app, a, "placement_id", spare_id.into()).await;
        change(&app, a, "status", "active".into()).await;
        app.database().write().execute(&schema("ready")).await.unwrap();
        app.registry().invalidate(far);
        test.clock().advance(Span::from_mins(6));
        work(&app).await;
        assert_eq!(ran.take(), once(&[a, far]));
        assert_eq!(queued(&spare).await.0.len(), 1, "queued where the tenant lives now");
        test.clock().advance(Span::from_hours(5));
        work(&app).await;
        assert!(ran.take().is_empty());

        // Dời suốt cả ngày: lượt đó bỏ, lượt sau một job, không phải hai.
        change(&app, a, "status", "moving".into()).await;
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(24));
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT, far]));
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(48));
        change(&app, a, "status", "active".into()).await;
        change(&app, b, "status", "active".into()).await;
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT, a, b, far]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_khach_giua_luot_khong_chay_lai() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let app = app(test, &ran, midnight()).await;
        let a = id(&app, "a").await;
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        assert_eq!(ran.take().get(&a), Some(&1));

        // Lượt dời thật: dòng job đã xong (giữ khoá của lượt) đi theo khách.
        let moves = app.api::<TenantMoves>().unwrap();
        let started = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        let done = moves.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        app.registry().invalidate(a);

        // Xếp lại cả lượt từ đầu (như trang của lượt chạy muộn sau khi khách đã dời): không ai có job thứ hai.
        let delete = Query::delete()
            .from_table(Alias::new(JOBS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(NO_TENANT.as_uuid()))
            .to_owned();
        app.database().write().execute(&delete).await.unwrap();
        work(&app).await;
        assert!(ran.take().is_empty());
        assert_eq!(queued(app.database()).await.1, 1, "the turn was walked again");
    })
    .await
    .unwrap();
}

/// Gói theo từng khách: khách có tên ở đây bị giới hạn, còn lại đủ quyền.
#[derive(Default)]
struct Plans(Mutex<HashMap<TenantId, Limited>>);

#[derive(Clone, Copy)]
enum Limited {
    WithoutShop,
    ReadOnly,
    Unknown,
}

#[async_trait::async_trait]
impl Entitlements for Plans {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default();
        match self.0.lock().unwrap().get(&tenant) {
            Some(Limited::WithoutShop) => return Ok(Arc::new(plan)),
            Some(Limited::ReadOnly) => plan.access = TenantAccess::ReadOnly,
            Some(Limited::Unknown) => return Err(Error::internal("the plan cannot be read")),
            None => {}
        }
        Ok(Arc::new(plan.enable_module("shop")))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

async fn app_with_plans(
    test: &TestDatabase,
    module: Shop,
    on: bool,
) -> (TestApp, Arc<Plans>, [TenantId; 3]) {
    test.clock().set(at(NOON));
    let plans = Arc::new(Plans::default());
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .provide::<dyn Entitlements>(plans.clone())
        .tenant("a")
        .tenant("b")
        .tenant("c");
    let builder = if on { builder.module(module) } else { builder.module_turned_off(module) };
    let app = builder.build().await.unwrap();
    let ids = [id(&app, "a").await, id(&app, "b").await, id(&app, "c").await];
    (app, plans, ids)
}

#[tokio::test]
async fn khach_ma_module_dang_tat_thi_bo_qua() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let (app, plans, [a, b, c]) = app_with_plans(test, Shop::new(&ran, midnight()), true).await;
        plans.0.lock().unwrap().insert(a, Limited::WithoutShop);
        plans.0.lock().unwrap().insert(b, Limited::ReadOnly);
        plans.0.lock().unwrap().insert(c, Limited::Unknown);
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT]));
        let (jobs, _) = queued(app.database()).await;
        assert_eq!(jobs.len(), 1, "nothing waits for a tenant without the module: {jobs:?}");
        // Gói của `c` đọc lại được: nhận job của lượt này.
        plans.0.lock().unwrap().remove(&c);
        test.clock().advance(Span::from_mins(6));
        work(&app).await;
        assert_eq!(ran.take(), once(&[c]));
        // Lượt sau, có module trở lại.
        plans.0.lock().unwrap().clear();
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(24));
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT, a, b, c]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn viec_luat_bat_buoc_van_chay_khi_goi_chi_doc() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let module = Shop { while_read_only: true, ..Shop::new(&ran, midnight()) };
        let (app, plans, [a, b, c]) = app_with_plans(test, module, true).await;
        plans.0.lock().unwrap().insert(a, Limited::WithoutShop);
        plans.0.lock().unwrap().insert(b, Limited::ReadOnly);
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT, b, c]));
    })
    .await
    .unwrap();
}

/// Module tắt trên máy chủ: job dọn theo hạn của nó chạy theo từng khách được, và không gói nào giữ lại (module tắt
/// không nằm trong gói nào).
#[tokio::test]
async fn job_don_theo_han_cua_module_tat_chay_theo_khach() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let module = Shop::new(&ran, midnight());
        let (app, plans, [a, b, c]) = app_with_plans(test, module, false).await;
        plans.0.lock().unwrap().insert(a, Limited::WithoutShop);
        test.clock().set(at(NEXT_MIDNIGHT));
        // Database chưa từng chạy module: không có bảng, không có gì để làm.
        work(&app).await;
        assert!(ran.take().is_empty());
        let shop = Shop::new(&ran, midnight());
        let modules = autoxide_kernel::unstable::module::Modules::new(vec![Box::new(shop)]);
        modules.unwrap().migrator().unwrap().up(app.database()).await.unwrap();
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT, a, b, c]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rai_viec_trong_khoang() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let window = Duration::from_secs(3600);
        let app = app(test, &ran, midnight().spread_over(window)).await;
        test.clock().set(at(NEXT_MIDNIGHT));
        app.modules().worker(50).unwrap().run_once().await.unwrap();
        let (jobs, _) = queued(app.database()).await;
        let end = at(NEXT_MIDNIGHT) + Span::from_hours(1);
        let times: Vec<Timestamp> = jobs.values().flatten().copied().collect();
        assert_eq!(times.len(), 3);
        assert!(times.iter().all(|time| *time >= at(NEXT_MIDNIGHT) && *time < end), "{times:?}");
        test.clock().set(end);
        work(&app).await;
        assert_eq!(ran.take().len(), 4);
    })
    .await
    .unwrap();
}

/// Máy chủ chết khi còn khách chưa tới chỗ trong khoảng rải, bật lại ở lượt sau: mỗi khách chạy bù một lần, không phải
/// hai. Trang của lịch mà máy này không biết (bản khác đang chạy cạnh) thì trả lại, không mất.
#[tokio::test]
async fn viec_chua_chay_cua_luot_truoc_nhuong_cho_luot_sau() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let window = Duration::from_secs(12 * 3600);
        let app = app(test, &ran, midnight().spread_over(window)).await;
        test.clock().set(at(NEXT_MIDNIGHT));
        app.modules().worker(50).unwrap().run_once().await.unwrap();
        let (jobs, _) = queued(app.database()).await;
        assert_eq!(jobs.len(), 3, "queued, not run yet");
        // Khách mặc định (đuôi id là 1) có chỗ ngay đầu khoảng: có thể đã chạy, các khách khác thì chưa.
        ran.take();
        test.clock().set(at(NEXT_MIDNIGHT) + Span::from_hours(36));
        app.modules().worker(50).unwrap().run_once().await.unwrap();
        test.clock().advance(Span::from_hours(12) - Span::from_millis(1));
        work(&app).await;
        let counts = ran.take();
        assert!(counts.len() >= 3 && counts.values().all(|count| *count == 1), "{counts:?}");

        let page = serde_json::json!({"$each_tenant": {
            "schedule": "shop.unknown", "turn": "1", "after": null,
            "at": at(NOON).as_unix_seconds(), "until": at("2027-02-01T00:00:00Z").as_unix_seconds(),
        }});
        replay_first_page(&app, &page.to_string()).await;
        work(&app).await;
        assert!(ran.take().is_empty(), "the module never sees the kernel's job");
        let open = Query::select()
            .column(Alias::new("attempts"))
            .from(Alias::new(JOBS))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("tenant_id")).eq(NO_TENANT.as_uuid()))
            .to_owned();
        let open = app.database().write().query_all(&open).await.unwrap();
        assert!(!open.is_empty(), "left for a server that knows the schedule");
    })
    .await
    .unwrap();
}

/// Dời giờ của lịch giữa lúc job đã xếp chưa chạy hết: lượt "hiện tại" theo giờ mới lùi về hôm trước, nhưng job của ngày mới
/// vẫn chạy, đúng một lần.
#[tokio::test]
async fn doi_gio_cua_lich_khong_mat_luot() {
    TestDatabase::run(async |test| {
        let ran = Ran::default();
        let window = Duration::from_secs(1800);
        let app = app(test, &ran, midnight().spread_over(window)).await;
        // Lượt ngày 10 (chỉ khách nền tảng có từ trước) làm xong trước đã.
        work(&app).await;
        test.clock().advance(Span::from_hours(1));
        work(&app).await;
        test.clock().set(at(NEXT_MIDNIGHT));
        app.modules().worker(50).unwrap().run_once().await.unwrap();
        ran.take();
        let two = Schedule::daily("shop.close", KIND, "02:00", "Asia/Ho_Chi_Minh");
        let next = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .module(Shop::new(&ran, two.for_each_tenant()))
            .multi_tenant()
            .build()
            .await
            .unwrap();
        test.clock().advance(Span::from_hours(1));
        work(&next).await;
        let counts = ran.take();
        assert!(counts.len() >= 3 && counts.values().all(|count| *count == 1), "{counts:?}");
        test.clock().advance(Span::from_hours(3));
        work(&next).await;
        assert!(ran.take().is_empty(), "the same date, already done");
        drop(app);
    })
    .await
    .unwrap();
}

/// Chế độ một khách: khách mặc định, cùng luật.
#[tokio::test]
async fn che_do_mot_khach() {
    TestDatabase::run(async |test| {
        test.clock().set(at(NOON));
        let ran = Ran::default();
        let builder = TestApp::builder(test).module(Shop::new(&ran, midnight()));
        let app = builder.build().await.unwrap();
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT]));
        test.clock().set(at(NEXT_MIDNIGHT));
        work(&app).await;
        work(&app).await;
        assert_eq!(ran.take(), once(&[DEFAULT_TENANT]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_sai_thi_khong_khoi_dong() {
    TestDatabase::run(async |test| {
        let wrong = Schedule::daily("shop.close", KIND, "00:00", "Asia/Saigon-City");
        let module = Shop::new(&Ran::default(), wrong);
        let app = TestApp::builder(test).module(module).build().await.unwrap();
        let error = app.modules().worker(1).err().unwrap().to_string();
        assert!(error.contains("`Asia/Saigon-City` is not an IANA time zone"), "{error}");
    })
    .await
    .unwrap();
}
