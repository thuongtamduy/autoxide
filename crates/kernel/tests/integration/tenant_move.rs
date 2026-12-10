//! Dời khách giữa các placement: dry-run không đổi gì; dời thật qua REST (job nền)
//! chép mọi dòng của khách — kể cả job chưa chạy và event chưa giao — sang database riêng, khách
//! nhận 503 trong lúc dời, xong thì dữ liệu ở đích, nguồn sạch, khách khác không bị chạm; dời về;
//! `keep_source` và `purge`; huỷ; chạy tiếp sau khi "chết" giữa chừng; các lỗi từ chối. Chạy trên
//! cả SQLite và Postgres (placement là một database thêm cùng loại).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::ExprTrait as _;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::host::tenancy::NewPlacement;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::PlacementKind;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use sea_orm::sea_query::{Alias, Expr, Query};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Serialize)]
struct Ship {
    item: String,
}

impl Job for Ship {
    const KIND: &'static str = "shop.ship";
}

#[derive(Serialize)]
struct Made {
    name: String,
}

impl Event for Made {
    const NAME: &'static str = "shop.made";
}

/// Job `shop.ship` thêm một món `shipped:<item>` vào database của khách; event `shop.made` được
/// ghi lại (khách, tên).
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<(TenantId, String)>>,
}

#[async_trait::async_trait]
impl JobHandler for Recorder {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.clone().unwrap();
        let item = job.payload["item"].as_str().unwrap_or_default();
        insert_item(&tenant, &format!("shipped:{item}")).await;
        Ok(())
    }
}

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let name = event.payload["name"].as_str().unwrap_or_default().to_owned();
        self.events.lock().unwrap().push((event.tenant.id(), name));
        Ok(())
    }
}

struct CreateItems;

impl autoxide_kernel::migration::Migration for CreateItems {
    fn name(&self) -> &'static str {
        "m0001_create_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("shop_items")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("name", 100))
                .column(schema::big_integer("price_minor"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("shop_items");
    }
}

struct Shop {
    recorder: Arc<Recorder>,
    outbox: Arc<Mutex<Option<Outbox>>>,
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
            .migrations(|| {
                vec![
                    Box::new(CreateItems),
                    autoxide_testkit::migration(
                        "m0002_create_jobs",
                        |plan| {
                            autoxide_kernel::migration::helper_tables(
                                plan,
                                "shop",
                                &[
                                    autoxide_kernel::migration::HelperTable::Events,
                                    autoxide_kernel::migration::HelperTable::Jobs,
                                ],
                            );
                        },
                        |plan| {
                            autoxide_kernel::migration::drop_helper_tables(
                                plan,
                                "shop",
                                &[
                                    autoxide_kernel::migration::HelperTable::Events,
                                    autoxide_kernel::migration::HelperTable::Jobs,
                                ],
                            );
                        },
                    ),
                ]
            })
            .events([EventInfo::new("shop.made", "An item was made.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.outbox.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        context.job(JobRegistration::new("shop.ship", self.recorder.clone()))?;
        context.subscribe(Subscription::new("shop.made", self.recorder.clone()))?;
        Ok(())
    }
}

pub(crate) async fn insert_item(tenant: &TenantContext, name: &str) {
    let insert = Query::insert()
        .into_table(Alias::new("shop_items"))
        .columns(["tenant_id", "id", "name", "price_minor", "created_at"].map(Alias::new))
        .values_panic([
            tenant.id().as_uuid().into(),
            Uuid::now_v7().into(),
            name.into(),
            1999i64.into(),
            Timestamp::now().into(),
        ])
        .to_owned();
    tenant.database().write().execute(&insert).await.unwrap();
}

/// Số dòng của khách `tenant` trong `table` ở database `database`.
pub(crate) async fn rows(
    database: &autoxide_kernel::database::Database,
    table: &str,
    tenant: TenantId,
) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    let row = database.write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

// `kernel.tenants.delete`: `tenant_lifecycle` xoá hẳn khách sau khi dời.
const PLATFORM: [&str; 4] = [
    "kernel.tenants.move",
    "kernel.tenants.read",
    "kernel.tenants.manage",
    "kernel.tenants.delete",
];

pub(crate) struct World {
    pub(crate) app: TestApp,
    recorder: Arc<Recorder>,
    outbox: Outbox,
}

pub(crate) async fn world(test: &TestDatabase) -> World {
    let recorder = Arc::new(Recorder::default());
    let slot = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        // Dời chờ TTL cache + thời gian tối đa của request: test bỏ qua thời gian chờ bằng
        // `skip_move_wait`, không hạ thời gian tối đa của request (hạ thì request chậm trên CI bị
        // cắt). TTL cache ngắn để mọi chỗ đọc khách thấy trạng thái mới sớm.
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Shop { recorder: recorder.clone(), outbox: slot.clone() })
        .tenant("a")
        .tenant("b")
        .placement("spare")
        .user("platform", 1, &PLATFORM)
        .user_in("a", "token-a", 2, &[])
        .build()
        .await
        .unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    World { app, recorder, outbox }
}

impl World {
    pub(crate) async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.registry().invalidate(self.app.tenant(slug).await.unwrap().id());
        self.app.tenant(slug).await.unwrap()
    }

    pub(crate) fn moves(&self) -> Arc<TenantMoves> {
        self.app.api::<TenantMoves>().unwrap()
    }

    /// Ba món, một job chưa chạy và một event chưa giao cho `a`; hai món cho `b`.
    pub(crate) async fn seed(&self) {
        let a = self.tenant("a").await;
        for name in ["kettle", "teapot", "cup"] {
            insert_item(&a, name).await;
        }
        let queue = JobQueue::new("shop");
        let ship = Ship { item: "kettle".to_owned() };
        let write_tx = a.db().begin_write().await.unwrap();
        queue.enqueue(&write_tx, &a, &ship, EnqueueOptions::default()).await.unwrap();
        write_tx.commit().await.unwrap();
        let made = Made { name: "kettle".to_owned() };
        let write_tx = a.db().begin_write().await.unwrap();
        self.outbox.record(&write_tx, &a, Actor::system(), None, &made).await.unwrap();
        write_tx.commit().await.unwrap();
        let b = self.tenant("b").await;
        for name in ["plate", "fork"] {
            insert_item(&b, name).await;
        }
    }

    async fn placement_of(&self, slug: &str) -> String {
        let answer =
            self.app.get(&format!("/api/v1/kernel/tenants/{slug}")).token("platform").send().await;
        let body = answer.unwrap().json();
        body["data"]["placement"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn dry_run_khong_doi_gi_roi_doi_that_qua_rest_va_doi_ve() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let a = world.tenant("a").await;
        let main = a.database().clone();

        // Dry-run (mặc định): kế hoạch, không đổi gì.
        let answer = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("platform")
            .json(json!({"to": "spare"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200);
        let plan = answer.json()["data"].clone();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        assert_eq!(plan["from"], json!("main"));
        assert_eq!(plan["to"], json!("spare"));
        let count = |table: &str| {
            plan["tables"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["table"] == json!(table))
                .map(|entry| entry["rows"].as_u64().unwrap())
        };
        assert_eq!(count("shop_items"), Some(3));
        assert_eq!(count("shop_jobs"), Some(1));
        assert_eq!(count("shop_events"), Some(1));
        assert_eq!(count("kernel_tenants"), None, "bảng mặt điều khiển không chép");
        assert_eq!(world.placement_of("a").await, "main");
        assert_eq!(world.tenant("a").await.status().as_str(), "active");

        // Qua MCP: cùng service, dry-run mặc định.
        let client = world.app.mcp("platform").await.unwrap();
        let called = client
            .call_tool(tool("kernel.move_tenant", json!({"tenant": "a", "to": "spare"})))
            .await
            .unwrap();
        let text = serde_json::to_string(&called.structured_content).unwrap();
        assert!(text.contains("shop_items"), "{text}");
        client.cancel().await.unwrap();
        assert_eq!(world.tenant("a").await.status().as_str(), "active");

        // Dời thật: 201, khách nhận 503 trong lúc chờ job.
        let answer = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("platform")
            .json(json!({"to": "spare", "dry_run": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201);
        let location = answer.header("location").to_owned();
        let started = answer.json()["data"].clone();
        assert_eq!(started["state"], json!("copying"));
        let status_path = location.trim_start_matches("/api/v1").to_owned();
        assert!(status_path.ends_with(started["id"].as_str().unwrap()), "{location}");
        let busy = world.app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
        assert_eq!(busy.status_code(), 503);
        assert_eq!(busy.json()["code"], json!("tenant_maintenance"));
        assert!(!busy.header("retry-after").is_empty());
        // Đổi khách đang dời: từ chối.
        let tenant_id = a.id();
        let patch = world
            .app
            .patch(&format!("/api/v1/kernel/tenants/{tenant_id}"))
            .token("platform")
            .json(json!({"status": "active"}))
            .send()
            .await
            .unwrap();
        assert_eq!(patch.status_code(), 409);
        assert_eq!(patch.json()["code"], json!("tenant_moving"));

        // Worker chạy job dời (và trả job của khách đang dời về hàng đợi).
        world.app.skip_move_wait().await.unwrap();
        let worker = world.app.modules().worker(4).unwrap();
        // Tới khi hết việc: job theo lịch của kernel (chế độ `multi`) có thể chiếm hết lượt đầu.
        while worker.run_once().await.unwrap() > 0 {}
        let answer = world.app.get(&format!("/api/v1{status_path}")).token("platform").send().await;
        let moved = answer.unwrap().json()["data"].clone();
        assert_eq!(moved["state"], json!("done"), "{moved}");
        assert_eq!(moved["error"], Value::Null);
        assert_eq!(world.placement_of("a").await, "spare");

        // Dữ liệu ở đích, nguồn sạch, khách `b` không bị chạm.
        let a = world.tenant("a").await;
        let spare = a.database().clone();
        let b = world.tenant("b").await;
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 3);
        assert_eq!(rows(&spare, "shop_jobs", a.id()).await, 1);
        assert_eq!(rows(&spare, "shop_events", a.id()).await, 1);
        for table in ["shop_items", "shop_jobs", "shop_events", "kernel_events"] {
            assert_eq!(rows(&main, table, a.id()).await, 0, "{table}");
        }
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2);
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 0);
        let ok = world.app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
        assert_eq!(ok.status_code(), 200);
        assert_eq!(ok.json()["data"]["status"], json!("active"));

        // Job đã được trả về (không tính lần chạy, hẹn sau 30 giây): cho tới giờ ngay rồi chạy —
        // chạy ở đích.
        let select = Query::select()
            .columns(["attempts", "run_at"].map(Alias::new))
            .from(Alias::new("shop_jobs"))
            .to_owned();
        let job = spare.write().query_one(&select).await.unwrap().unwrap();
        assert_eq!(job.try_get::<i32>("", "attempts").unwrap(), 0);
        let update = Query::update()
            .table(Alias::new("shop_jobs"))
            .value(Alias::new("run_at"), Timestamp::now() - SignedDuration::from_secs(1))
            .to_owned();
        spare.write().execute(&update).await.unwrap();
        assert!(worker.run_once().await.unwrap() >= 1);
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 4);
        // Event chưa giao đi theo và được giao ở đích, kèm `kernel.tenant_moved`.
        let dispatcher = world.app.modules().dispatcher().unwrap();
        dispatcher.run_once().await.unwrap();
        assert_eq!(*world.recorder.events.lock().unwrap(), [(a.id(), "kettle".to_owned())]);
        let moved_events = Query::select()
            .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
            .from(Alias::new("kernel_events"))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_moved"))
            .and_where(Expr::col(Alias::new("delivered_at")).is_not_null())
            .to_owned();
        let row = spare.write().query_one(&moved_events).await.unwrap().unwrap();
        assert_eq!(row.try_get::<i64>("", "n").unwrap(), 1);

        // Dời về `main` bằng service (đường của CLI), chạy ngay.
        let moves = world.moves();
        let back = moves.start(Actor::system(), "a", "main", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        let back = moves.run(back.id, "test").await.unwrap();
        assert_eq!(back.state, "done");
        assert_eq!(world.placement_of("a").await, "main");
        assert_eq!(rows(&main, "shop_items", a.id()).await, 4);
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 0);
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2);
        let item = back.tables.iter().find(|table| table.table == "shop_items").unwrap();
        assert_eq!(item.rows, 4);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn giu_ban_cu_huy_chay_tiep_va_tu_choi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let moves = world.moves();
        let a = world.tenant("a").await;
        let b = world.tenant("b").await;
        let main = a.database().clone();
        let code = |result: Result<_, Error>| {
            result
                .map(|_: autoxide_kernel::unstable::tenancy::TenantMove| ())
                .unwrap_err()
                .code()
                .to_owned()
        };

        // Từ chối.
        let start = async |tenant: &str, to: &str| {
            code(moves.start(Actor::system(), tenant, to, false, false).await)
        };
        assert_eq!(start("default", "spare").await, "tenant_move_platform");
        assert_eq!(start("a", "main").await, "tenant_move_same_placement");
        assert_eq!(start("a", "nowhere").await, "tenant_placement_not_found");
        assert_eq!(start("nobody", "spare").await, "tenant_not_found");
        let suspend = world
            .app
            .patch(&format!("/api/v1/kernel/tenants/{}", b.id()))
            .token("platform")
            .json(json!({"status": "suspended"}))
            .send()
            .await
            .unwrap();
        assert_eq!(suspend.status_code(), 200);
        assert_eq!(start("b", "spare").await, "tenant_move_not_active");
        let resume = world
            .app
            .patch(&format!("/api/v1/kernel/tenants/{}", b.id()))
            .token("platform")
            .json(json!({"status": "active"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resume.status_code(), 200);
        // Placement chưa migrate, và placement cùng database với `main`: dry-run nêu mọi lý do.
        let placements =
            autoxide_kernel::host::tenancy::placements(world.app.modules(), world.app.registry())
                .unwrap();
        let empty = test.extra_database().await.unwrap();
        placements
            .add(NewPlacement::new("empty", PlacementKind::Dedicated, empty.parse().unwrap()))
            .await
            .unwrap();
        placements
            .add(NewPlacement::new("alias", PlacementKind::Shared, test.url().parse().unwrap()))
            .await
            .unwrap();
        let plan = moves.plan("a", "empty", false, Language::En).await.unwrap();
        let codes: Vec<&str> = plan.blocking.iter().map(|blocker| blocker.code.as_str()).collect();
        assert_eq!(codes, ["tenant_placement_behind", "tenant_move_schema_differs"], "{plan:?}");
        assert!(!plan.ready);
        assert_eq!(start("a", "empty").await, "tenant_placement_behind");
        let plan = moves.plan("a", "alias", false, Language::Vi).await.unwrap();
        assert_eq!(plan.blocking[0].code, "tenant_move_same_database");
        assert!(plan.blocking[0].message.contains("cùng database"), "{plan:?}");

        // Giữ bản cũ: dữ liệu còn ở nguồn, hàng đợi job và outbox ở nguồn thì không.
        let kept = moves.start(Actor::system(), "a", "spare", true, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        let kept = moves.run(kept.id, "test").await.unwrap();
        assert_eq!((kept.state.as_str(), kept.keep_source), ("done", true));
        let spare = world.tenant("a").await.database().clone();
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 3);
        assert_eq!(rows(&main, "shop_items", a.id()).await, 3);
        assert_eq!(rows(&main, "shop_jobs", a.id()).await, 0);
        assert_eq!(rows(&main, "shop_events", a.id()).await, 0);
        assert_eq!(
            code(moves.purge("a", "spare").await.map(|_| kept.clone())),
            "tenant_purge_current"
        );
        let purged = moves.purge("a", "main").await.unwrap();
        assert!(purged.iter().any(|table| table.table == "shop_items" && table.rows == 3));
        assert_eq!(rows(&main, "shop_items", a.id()).await, 0);
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2);

        // Huỷ lượt dời chưa đổi placement: dòng đã chép ở đích bị xoá, khách trở lại `active`.
        let moving = moves.start(Actor::system(), "b", "spare", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        assert_eq!(start("b", "empty").await, "tenant_move_unfinished");
        let copied = moves.step(moving.id, "crashed").await.unwrap();
        assert_eq!(copied.state, "copied");
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 2);
        let aborted = moves.abort("b").await.unwrap();
        assert_eq!(aborted.state, "aborted");
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 0);
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2);
        assert_eq!(world.tenant("b").await.status().as_str(), "active");
        assert_eq!(world.placement_of("b").await, "main");

        // Chết sau khi chép, trước khi đổi placement: chạy lại thì tiếp đúng lượt đó, tới xong.
        let moving = moves.start(Actor::system(), "b", "spare", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        let copied = moves.step(moving.id, "crashed").await.unwrap();
        assert_eq!(copied.state, "copied");
        let plan = moves.plan("b", "spare", false, Language::En).await.unwrap();
        assert_eq!((plan.ready, plan.resumes), (true, Some(moving.id)));
        let resumed = moves.start(Actor::system(), "b", "spare", false, false).await.unwrap();
        assert_eq!(resumed.id, moving.id);
        let switched = moves.step(moving.id, "crashed-again").await.unwrap();
        assert_eq!(switched.state, "switched");
        // Đã đổi placement: không huỷ được nữa, chỉ chạy tiếp.
        assert_eq!(code(moves.abort("b").await), "tenant_move_not_abortable");
        let done = moves.run(moving.id, "test").await.unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(world.placement_of("b").await, "spare");
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 2);
        assert_eq!(rows(&main, "shop_items", b.id()).await, 0);
        let fetched = moves.get("b", moving.id).await.unwrap();
        assert_eq!(fetched, done);
        assert_eq!(code(moves.get("a", moving.id).await), "tenant_move_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhan_su_nen_tang_doi_duoc_khach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let refused = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("token-a")
            .json(json!({"to": "spare"}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), 403);
        let missing = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("platform")
            .json(json!({"to": "nowhere"}))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status_code(), 404);
        assert_eq!(missing.json()["code"], json!("tenant_placement_not_found"));
        let platform = world
            .app
            .post("/api/v1/kernel/tenants/default/move")
            .token("platform")
            .json(json!({"to": "spare", "dry_run": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(platform.status_code(), 409);
        assert_eq!(platform.json()["code"], json!("tenant_move_platform"));
    })
    .await
    .unwrap();
}

/// Job dời khách hết lượt thử lại: lượt dời được đánh dấu `gave_up` (task MCP thất bại thay vì `working` mãi), vẫn
/// nằm ở trạng thái cũ; dời lại tới cùng đích thì tiếp tục và xoá cờ. Trước bản vá, không gì cho biết job đã bỏ cuộc.
#[tokio::test]
async fn job_doi_khach_het_luot_thu_danh_dau_bo_cuoc() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let answer = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("platform")
            .json(json!({"to": "spare", "dry_run": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201);
        let started = answer.json()["data"].clone();
        assert_eq!(started["gave_up"], json!(false), "{started}");
        let id: Uuid = started["id"].as_str().unwrap().parse().unwrap();
        let status_path = answer.header("location").to_owned();
        world.app.skip_move_wait().await.unwrap();

        // Bên khác giữ lease (lượt dời vẫn đang chạy): lượt thử cuối của job lỗi `tenant_move_running` nhưng KHÔNG
        // phải bỏ cuộc.
        let control = world.app.database().write();
        let set_runner_until = |until: Timestamp| {
            Query::update()
                .table(Alias::new("kernel_tenant_moves"))
                .value(Alias::new("runner"), "someone-else")
                .value(Alias::new("runner_until"), until)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned()
        };
        control
            .execute(&set_runner_until(Timestamp::now() + SignedDuration::from_hours(1)))
            .await
            .unwrap();
        let last = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("attempts"), autoxide_kernel::host::job::DEFAULT_MAX_ATTEMPTS - 1)
            .value(Alias::new("failed_at"), Option::<Timestamp>::None)
            .value(Alias::new("run_at"), Timestamp::now() - SignedDuration::from_secs(1))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.move_tenant"))
            .to_owned();
        control.execute(&last).await.unwrap();
        let worker = world.app.modules().worker(4).unwrap();
        let drain = async || while worker.run_once().await.unwrap() > 0 {};
        drain().await;
        let read = world.app.get(&status_path).token("platform").send().await.unwrap().json();
        assert_eq!(read["data"]["gave_up"], json!(false), "{read}");

        // Lỗi thật ở lượt thử cuối (placement đích không còn trong sổ): bỏ cuộc.
        control
            .execute(&set_runner_until(Timestamp::now() - SignedDuration::from_secs(1)))
            .await
            .unwrap();
        let point_to = |placement: Uuid| {
            Query::update()
                .table(Alias::new("kernel_tenant_moves"))
                .value(Alias::new("to_placement_id"), placement)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned()
        };
        let select = Query::select()
            .column(Alias::new("to_placement_id"))
            .from(Alias::new("kernel_tenant_moves"))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let row = control.query_one(&select).await.unwrap().unwrap();
        let spare: Uuid = row.try_get("", "to_placement_id").unwrap();
        control.execute(&point_to(Uuid::now_v7())).await.unwrap();
        control.execute(&last).await.unwrap();
        drain().await;
        let read = world.app.get(&status_path).token("platform").send().await.unwrap().json();
        assert_eq!(read["data"]["gave_up"], json!(true), "{read}");
        assert_eq!(read["data"]["state"], json!("copying"), "{read}");

        // Sửa xong, dời lại tới cùng đích: tiếp tục lượt cũ, cờ được xoá, chạy xong.
        control.execute(&point_to(spare)).await.unwrap();
        let moves = world.moves();
        let resumed = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        assert_eq!(resumed.id, id);
        assert!(!resumed.gave_up);
        let done = moves.run(id, "test").await.unwrap();
        assert_eq!(done.state, "done");
        assert!(!done.gave_up);
    })
    .await
    .unwrap();
}

/// Worker chết giữa lượt thử cuối của job dời khách (vẫn giữ lease của lượt dời, không ghi được kết quả): lượt dọn của
/// hàng đợi đưa job vào dead-letter queue và đánh dấu `gave_up` qua cùng móc với lượt thử cuối bị lỗi. Trước bản vá chỉ
/// lỗi trả về mới đánh dấu, worker chết thì lượt dời `working` mãi.
#[tokio::test]
async fn worker_chet_o_luot_thu_cuoi_cua_job_doi_khach_danh_dau_bo_cuoc() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let answer = world
            .app
            .post("/api/v1/kernel/tenants/a/move")
            .token("platform")
            .json(json!({"to": "spare", "dry_run": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201);
        let status_path = answer.header("location").to_owned();
        let id: Uuid = answer.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let control = world.app.database().write();
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.move_tenant"))
            .to_owned();
        let job: Uuid =
            control.query_one(&select).await.unwrap().unwrap().try_get("", "id").unwrap();
        // Như worker đã lấy lượt thử cuối, giành lease của lượt dời, rồi chết (hạn giữ hết từ lâu, quá ân hạn).
        let crashed = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("attempts"), Expr::col(Alias::new("max_attempts")))
            .value(Alias::new("claimed_by"), "dead-worker")
            .value(Alias::new("claimed_until"), Timestamp::now() - SignedDuration::from_mins(10))
            .and_where(Expr::col(Alias::new("id")).eq(job))
            .to_owned();
        control.execute(&crashed).await.unwrap();
        let leased = Query::update()
            .table(Alias::new("kernel_tenant_moves"))
            .value(Alias::new("runner"), format!("job-{job}"))
            .value(Alias::new("runner_until"), Timestamp::now() + SignedDuration::from_hours(1))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        control.execute(&leased).await.unwrap();

        let worker = world.app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let read = world.app.get(&status_path).token("platform").send().await.unwrap().json();
        assert_eq!(read["data"]["gave_up"], json!(true), "{read}");
        assert_eq!(read["data"]["state"], json!("copying"), "{read}");
    })
    .await
    .unwrap();
}

/// Giữa bước đổi placement (`switched`) và bước dọn nguồn: khách đã `active` ở đích nên đọc / ghi đi vào đích (bản ở
/// nguồn còn nguyên tới bước dọn, không ai đọc ghi vào đó); job và event còn bản sao ở nguồn không chạy hai lần; dời
/// lần nữa tới placement khác (kể cả về chính nguồn — bước dọn sắp xoá dữ liệu ở đó) bị chặn, dời tới cùng đích thì
/// chạy tiếp lượt cũ; xong thì nguồn sạch và dữ liệu ghi trong lúc chờ dọn còn nguyên ở đích.
#[tokio::test]
async fn giua_doi_placement_va_don_nguon() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let moves = world.moves();
        let main = world.tenant("a").await.database().clone();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        assert_eq!(moves.step(moving.id, "crashed").await.unwrap().state, "copied");
        assert_eq!(moves.step(moving.id, "crashed").await.unwrap().state, "switched");

        // Khách phục vụ từ đích ngay; bản ở nguồn còn nguyên.
        let a = world.tenant("a").await;
        assert_eq!(a.status().as_str(), "active");
        assert_eq!(world.placement_of("a").await, "spare");
        let spare = a.database().clone();
        let ok = world.app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
        assert_eq!(ok.status_code(), 200, "{}", ok.text());
        insert_item(&a, "saucer").await;
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 4);
        assert_eq!(rows(&main, "shop_items", a.id()).await, 3);
        assert_eq!(rows(&main, "shop_jobs", a.id()).await, 1);
        // Gieo lại khách (`autoxide tenant provision`) khi lượt dời chưa dọn xong: bị từ chối, không ghi vào nơi nào.
        let admin = world.app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        let refused = admin.provision(Actor::system(), "a").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_moving");

        // Job và event có hai bản (nguồn chưa dọn, đích): chỉ bản ở đích chạy, một lần.
        let worker = world.app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 5, "job chạy ở đích");
        assert_eq!(rows(&main, "shop_items", a.id()).await, 3, "bản sao job ở nguồn không chạy");
        let dispatcher = world.app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        assert_eq!(*world.recorder.events.lock().unwrap(), [(a.id(), "kettle".to_owned())]);

        // Dời lần nữa: placement khác (về nguồn, nơi bước dọn sắp xoá) bị chặn, cả dry run lẫn chạy thật.
        let refused = moves.start(Actor::system(), "a", "main", false, false).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_move_unfinished");
        let plan = moves.plan("a", "main", false, Language::En).await.unwrap();
        assert!(!plan.ready);
        assert!(plan.blocking.iter().any(|b| b.code == "tenant_move_unfinished"), "{plan:?}");
        // Cùng đích: chạy tiếp đúng lượt cũ (bước dọn), không mở lượt mới.
        let resumed = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        assert_eq!((resumed.id, resumed.state.as_str()), (moving.id, "switched"));
        let done = moves.run(moving.id, "test").await.unwrap();
        assert_eq!(done.state, "done");
        for table in ["shop_items", "shop_jobs", "shop_events", "kernel_events"] {
            assert_eq!(rows(&main, table, a.id()).await, 0, "{table}");
        }
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 5);
        assert_eq!(world.tenant("a").await.status().as_str(), "active");
        // Xong rồi thì dời về được như thường.
        let back = moves.start(Actor::system(), "a", "main", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        assert_eq!(moves.run(back.id, "test").await.unwrap().state, "done");
        assert_eq!(rows(&main, "shop_items", a.id()).await, 5);
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 0);
    })
    .await
    .unwrap();
}
