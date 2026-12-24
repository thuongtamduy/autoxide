//! Event lỡ trong lúc module bị tắt (`Manifest::after_missed_events`): module bật lại thì mỗi khách có event lỡ chạy đúng
//! loại job đối chiếu, dù event đã bị dọn khỏi outbox; module tắt vì gói của khách hay vì cấu hình máy chủ; event lỡ đúng
//! lúc job đang chạy thì có job nữa; mấy bộ phát cùng chạy vẫn một job chờ; job đi theo khách khi tách / gộp. Chạy trên cả
//! SQLite và Postgres, bằng đồng hồ giả.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::tenancy::{
    DEFAULT_TENANT, RelocationInput, RelocationKind, TenantRelocations,
};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Order, Query};
use serde::Serialize;

use super::dormant::placement;
use super::dormant_relocation::{org_tree, split};

const RECONCILE: &str = "engage.reconcile";

#[derive(Serialize)]
struct PostDeleted {
    number: u32,
}

impl Event for PostDeleted {
    const NAME: &'static str = "posts.post_deleted";
}

/// Module phát event, gói nào cũng có.
struct Posts(Arc<Mutex<Option<Outbox>>>);

impl Module for Posts {
    fn manifest(&self) -> Manifest {
        Manifest::new("posts", "")
            .always_enabled()
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_events",
                    |plan| helper_tables(plan, "posts", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "posts", &[HelperTable::Events]),
                )]
            })
            .events([EventInfo::new(PostDeleted::NAME, "A post was deleted.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        Ok(())
    }
}

type Hook = Box<dyn Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

/// Việc module `engage` đã làm.
#[derive(Clone, Default)]
struct Seen(Arc<SeenInner>);

#[derive(Default)]
struct SeenInner {
    events: Mutex<Vec<(TenantId, u64)>>,
    reconciled: Mutex<Vec<TenantId>>,
    /// Bên nhận event trả lỗi.
    failing: AtomicBool,
    /// Chạy một lần, giữa lần đối chiếu kế tiếp.
    during: Mutex<Option<Hook>>,
}

impl Seen {
    fn events(&self) -> Vec<(TenantId, u64)> {
        let mut events = std::mem::take(&mut *self.0.events.lock().unwrap());
        events.sort_unstable();
        events
    }

    fn reconciled(&self) -> Vec<TenantId> {
        let mut tenants = std::mem::take(&mut *self.0.reconciled.lock().unwrap());
        tenants.retain(|tenant| *tenant != DEFAULT_TENANT);
        tenants.sort_unstable();
        tenants
    }
}

#[async_trait::async_trait]
impl EventHandler for Seen {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if self.0.failing.load(Ordering::SeqCst) {
            return Err(Error::internal("not now"));
        }
        let number = event.payload["number"].as_u64().unwrap();
        self.0.events.lock().unwrap().push((event.tenant.id(), number));
        Ok(())
    }
}

#[async_trait::async_trait]
impl JobHandler for Seen {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        assert_eq!(job.payload, serde_json::Value::Null);
        let hook = self.0.during.lock().unwrap().take();
        if let Some(hook) = hook {
            hook().await;
        }
        self.0.reconciled.lock().unwrap().push(job.tenant.as_ref().unwrap().id());
        Ok(())
    }
}

/// Module giữ bản sao trạng thái của `posts` qua event.
struct Engage {
    seen: Seen,
    kind: &'static str,
}

impl Engage {
    fn new(seen: &Seen) -> Self {
        Engage { seen: seen.clone(), kind: RECONCILE }
    }
}

impl Module for Engage {
    fn manifest(&self) -> Manifest {
        Manifest::new("engage", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| helper_tables(plan, "engage", &[HelperTable::Jobs]),
                    |plan| drop_helper_tables(plan, "engage", &[HelperTable::Jobs]),
                )]
            })
            .after_missed_events(self.kind)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new(PostDeleted::NAME, Arc::new(self.seen.clone())))?;
        context.job(JobRegistration::new(RECONCILE, Arc::new(self.seen.clone())))
    }
}

/// Khách trong tập này không có `engage` trong gói.
#[derive(Clone, Default)]
struct Plans(Arc<Mutex<HashSet<TenantId>>>);

impl Plans {
    fn turn_off(&self, tenant: TenantId) {
        self.0.lock().unwrap().insert(tenant);
    }

    fn turn_on(&self, tenant: TenantId) {
        self.0.lock().unwrap().remove(&tenant);
    }
}

#[async_trait::async_trait]
impl Entitlements for Plans {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let plan = TenantEntitlements::default();
        let without = self.0.lock().unwrap().contains(&tenant);
        Ok(Arc::new(if without { plan } else { plan.enable_module("engage") }))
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

/// Một máy chủ trên database của `test`: `engage` bật hay tắt bằng cấu hình.
struct Server {
    app: TestApp,
    outbox: Outbox,
}

async fn server(test: &TestDatabase, engage: Engage, on: bool, plans: &Plans) -> Server {
    let outbox = Arc::new(Mutex::new(None));
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
        .provide::<dyn Entitlements>(Arc::new(plans.clone()))
        .module(Posts(outbox.clone()))
        .multi_tenant();
    let builder = if on { builder.module(engage) } else { builder.module_turned_off(engage) };
    let app = builder.build().await.unwrap();
    app.skip_relocation_wait().unwrap();
    let outbox = outbox.lock().unwrap().clone().unwrap();
    Server { app, outbox }
}

/// Khách `a`, `b` và placement `spare`, dựng trên database trống bằng một app riêng (các máy chủ của bài mở sau).
async fn tenants(test: &TestDatabase, installed: bool) -> (TenantId, TenantId) {
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Posts(Arc::default()))
        .tenant("a")
        .tenant("b")
        .placement("spare");
    let builder = if installed { builder.module(Engage::new(&Seen::default())) } else { builder };
    let app = builder.build().await.unwrap();
    // Event của kernel về các khách vừa tạo: giao hết ở đây, bài test chỉ còn thấy event của nó.
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    (app.tenant("a").await.unwrap().id(), app.tenant("b").await.unwrap().id())
}

impl Server {
    async fn delete_post(&self, slug: &str, number: u32) {
        let tenant = self.app.tenant(slug).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let event = PostDeleted { number };
        self.outbox.record(&transaction, &tenant, Actor::system(), None, &event).await.unwrap();
        transaction.commit().await.unwrap();
    }

    async fn deliver(&self) {
        let dispatcher = self.app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
    }

    async fn work(&self) {
        let worker = self.app.modules().worker(10).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
    }
}

async fn count(database: &Database, table: &str) -> usize {
    let select = Query::select().column(Alias::new("id")).from(Alias::new(table)).to_owned();
    database.write().query_all(&select).await.unwrap().len()
}

/// Khách của các job đối chiếu còn chờ ở `database`, trừ khách nền tảng (lượt tách / gộp ghi event của kernel ở đó).
async fn waiting(database: &Database) -> Vec<TenantId> {
    let select = Query::select()
        .column(Alias::new("tenant_id"))
        .from(Alias::new("engage_jobs"))
        .and_where(Expr::col(Alias::new("kind")).eq(RECONCILE))
        .and_where(Expr::col(Alias::new("completed_at")).is_null())
        .and_where(Expr::col(Alias::new("failed_at")).is_null())
        .order_by(Alias::new("tenant_id"), Order::Asc)
        .to_owned();
    let rows = database.write().query_all(&select).await.unwrap();
    rows.iter()
        .map(|row| TenantId::from_uuid(row.try_get::<uuid::Uuid>("", "tenant_id").unwrap()))
        .filter(|tenant| *tenant != DEFAULT_TENANT)
        .collect()
}

#[tokio::test]
async fn goi_khong_co_module_bat_lai_thi_doi_chieu_mot_lan() {
    TestDatabase::run(async |test| {
        test.clock().set("2027-01-10T05:00:00Z".parse::<Timestamp>().unwrap());
        let (a, b) = tenants(test, true).await;
        let (seen, plans) = (Seen::default(), Plans::default());
        let server = server(test, Engage::new(&seen), true, &plans).await;
        let database = server.app.database();

        // Module đang bật: giao như thường, không có job đối chiếu.
        server.delete_post("a", 1).await;
        server.deliver().await;
        assert_eq!(seen.events(), [(a, 1)]);
        assert!(waiting(database).await.is_empty());

        // Gói của `a` bỏ module: event không tới, một job chờ dù lỡ nhiều event; `b` không bị ảnh hưởng.
        plans.turn_off(a);
        for number in 2..5 {
            server.delete_post("a", number).await;
            server.delete_post("b", number).await;
        }
        server.deliver().await;
        assert_eq!(seen.events(), [(b, 2), (b, 3), (b, 4)]);
        assert_eq!(waiting(database).await, [a]);
        server.work().await;
        assert!(seen.reconciled().is_empty(), "the plan still lacks the module");

        // Outbox dọn theo hạn thường lệ, không giữ gì vì module đang tắt.
        test.clock().advance(Span::from_days(8));
        server.deliver().await;
        assert_eq!(count(database, "posts_events").await, 0);
        server.work().await;
        assert!(seen.reconciled().is_empty());

        // Bật lại: job chạy đúng một lần, event mới giao như thường.
        plans.turn_on(a);
        test.clock().advance(Span::from_hours(1));
        server.work().await;
        assert_eq!(seen.reconciled(), [a]);
        server.delete_post("a", 9).await;
        server.deliver().await;
        test.clock().advance(Span::from_hours(2));
        server.work().await;
        assert_eq!(seen.events(), [(a, 9)]);
        assert!(seen.reconciled().is_empty());

        // Tắt lần nữa: lại một job mới (job cũ đã xong không giữ khoá).
        plans.turn_off(a);
        server.delete_post("a", 10).await;
        server.deliver().await;
        plans.turn_on(a);
        server.work().await;
        assert_eq!(seen.reconciled(), [a]);
    })
    .await
    .unwrap();
}

/// Event lỡ đúng lúc job đối chiếu đang chạy (bật rồi tắt lại ngay, hay một máy chủ còn chạy cấu hình cũ): bên chạy có thể
/// đã đọc trạng thái trước thay đổi đó, nên phải có thêm một lần.
#[tokio::test]
async fn event_lo_trong_luc_doi_chieu_thi_doi_chieu_nua() {
    TestDatabase::run(async |test| {
        let (a, _) = tenants(test, true).await;
        let (seen, plans) = (Seen::default(), Plans::default());
        let server = Arc::new(server(test, Engage::new(&seen), true, &plans).await);
        plans.turn_off(a);
        server.delete_post("a", 1).await;
        server.deliver().await;
        plans.turn_on(a);
        let (inner, toggled) = (server.clone(), plans.clone());
        *seen.0.during.lock().unwrap() = Some(Box::new(move || {
            let (server, plans) = (inner.clone(), toggled.clone());
            Box::pin(async move {
                plans.turn_off(a);
                server.delete_post("a", 2).await;
                server.deliver().await;
                plans.turn_on(a);
            })
        }));
        server.work().await;
        assert_eq!(seen.reconciled(), [a, a]);
        assert!(waiting(server.app.database()).await.is_empty());
        assert!(seen.events().is_empty());
    })
    .await
    .unwrap();
}

/// Lần giao riêng (thử lại) rơi vào lúc module đã tắt: cũng là event lỡ.
#[tokio::test]
async fn lan_giao_lai_roi_vao_luc_tat() {
    TestDatabase::run(async |test| {
        test.clock().set("2027-01-10T05:00:00Z".parse::<Timestamp>().unwrap());
        let (a, b) = tenants(test, true).await;
        let (seen, plans) = (Seen::default(), Plans::default());
        let on = server(test, Engage::new(&seen), true, &plans).await;
        seen.0.failing.store(true, Ordering::SeqCst);
        on.delete_post("a", 1).await;
        on.delete_post("b", 1).await;
        on.deliver().await;
        assert!(waiting(on.app.database()).await.is_empty(), "a failure is retried, not missed");
        seen.0.failing.store(false, Ordering::SeqCst);

        // `a`: gói bỏ module trước lần thử lại. `b`: máy chủ khởi động lại không có module.
        plans.turn_off(a);
        test.clock().advance(Span::from_mins(1));
        let off = server(test, Engage::new(&Seen::default()), false, &plans).await;
        let (one, two) =
            (on.app.modules().dispatcher().unwrap(), off.app.modules().dispatcher().unwrap());
        let (from_on, from_off) = tokio::join!(one.run_once(), two.run_once());
        assert_eq!(from_on.unwrap() + from_off.unwrap(), 2);
        off.deliver().await;
        // `b` tới tay module nếu máy chủ còn bật nhận dòng đó trước, còn không thì có job: không bao giờ mất cả hai.
        let mut covered: HashSet<TenantId> =
            seen.events().iter().map(|(tenant, _)| *tenant).collect();
        covered.extend(waiting(on.app.database()).await);
        assert_eq!(covered, HashSet::from([a, b]));
        assert_eq!(count(on.app.database(), "kernel_event_deliveries").await, 2);
        plans.turn_on(a);
        on.work().await;
        assert!(seen.reconciled().contains(&a));
    })
    .await
    .unwrap();
}

/// Module tắt bằng cấu hình máy chủ (`AUTOXIDE_MODULES`): mấy bộ phát cùng chạy vẫn một job chờ mỗi khách, job không chạy
/// tới khi có máy chủ bật module.
#[tokio::test]
async fn may_chu_tat_module_bat_lai_thi_doi_chieu() {
    TestDatabase::run(async |test| {
        let (a, b) = tenants(test, true).await;
        let (seen, plans) = (Seen::default(), Plans::default());
        let off = server(test, Engage::new(&seen), false, &plans).await;
        for number in 0..20 {
            off.delete_post("a", number).await;
        }
        off.delete_post("b", 1).await;
        let dispatchers: Vec<_> = (0..4).map(|_| off.app.modules().dispatcher().unwrap()).collect();
        let runs = dispatchers.iter().map(|one| one.run_once());
        let handled: usize =
            futures_util::future::join_all(runs).await.into_iter().map(Result::unwrap).sum();
        assert_eq!(handled, 21);
        assert_eq!(waiting(off.app.database()).await, [a, b]);
        off.work().await;
        assert!(seen.reconciled().is_empty(), "no server runs the module");

        let on = server(test, Engage::new(&seen), true, &plans).await;
        on.work().await;
        assert_eq!(seen.reconciled(), [a, b]);
        assert!(seen.events().is_empty(), "the events themselves are not delivered later");
        // Đang nâng dần: máy chủ cũ (chưa bật) còn giao thêm một event sau lần đối chiếu.
        on.delete_post("b", 2).await;
        off.deliver().await;
        on.work().await;
        assert_eq!(seen.reconciled(), [b]);
    })
    .await
    .unwrap();
}

/// Database chưa từng chạy module: không có bảng job, event vẫn giao bình thường và không ghi gì.
#[tokio::test]
async fn module_chua_tung_cai_thi_khong_no_gi() {
    TestDatabase::run(async |test| {
        tenants(test, false).await;
        let off = server(test, Engage::new(&Seen::default()), false, &Plans::default()).await;
        off.delete_post("a", 1).await;
        assert_eq!(off.app.modules().dispatcher().unwrap().run_once().await.unwrap(), 1);
        assert_eq!(off.app.modules().dispatcher().unwrap().run_once().await.unwrap(), 0);
        let tables = autoxide_testkit::schema_snapshot(off.app.database()).await.unwrap();
        assert!(!tables.table_names().contains(&"engage_jobs"));
    })
    .await
    .unwrap();
}

/// Tách: hai khách đều cần đối chiếu phần của mình. Gộp: một job ở khách nhận.
#[tokio::test]
async fn job_doi_chieu_di_theo_khach_khi_tach_va_gop() {
    TestDatabase::run(async |test| {
        let (a, _) = tenants(test, true).await;
        let (seen, plans) = (Seen::default(), Plans::default());
        let off = server(test, Engage::new(&seen), false, &plans).await;
        let (root, north) = org_tree(&off.app).await;
        off.delete_post("a", 1).await;
        off.deliver().await;
        assert_eq!(waiting(off.app.database()).await, [a]);

        let service = off.app.api::<TenantRelocations>().unwrap();
        let run = async |input: &RelocationInput| {
            off.deliver().await;
            let started = service.start(Actor::system(), input, None, false).await.unwrap();
            let done = service.run(started.id, "test").await.unwrap();
            assert_eq!(done.state, "done", "{done:?}");
        };
        run(&split(north)).await;
        let spare = placement(&off.app, "spare").await;
        let branch = off.app.tenant("a-north").await.unwrap().id();
        assert_eq!(waiting(off.app.database()).await, [a]);
        assert_eq!(waiting(&spare).await, [branch]);

        let back = "North comes back.".to_owned();
        let merge = RelocationInput::new(RelocationKind::Merge, "a-north".to_owned(), back)
            .into(Some("a".to_owned()))
            .under_org(Some(root.as_uuid()));
        run(&merge).await;
        assert_eq!(waiting(off.app.database()).await, [a], "the same work, once");
        assert!(waiting(&spare).await.is_empty());

        let on = server(test, Engage::new(&seen), true, &plans).await;
        on.work().await;
        assert_eq!(seen.reconciled(), [a]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_loai_job_khong_co_thi_khong_khoi_dong() {
    let engage = Engage { seen: Seen::default(), kind: "engage.missing" };
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(engage).build().await.unwrap();
        let error = app.modules().worker(1).err().unwrap().to_string();
        assert!(error.contains("names job kind `engage.missing` for missed events"), "{error}");
    })
    .await
    .unwrap();
}
