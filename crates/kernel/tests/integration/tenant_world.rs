//! Hai khách `a`, `b` trên placement `main`, một placement `spare`, module mẫu `shop` có bảng dữ liệu, job và event: đồ dùng
//! chung của các bài về vòng đời khách.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::ExprTrait as _;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::sea_query::{Alias, Expr, Query};
use serde::Serialize;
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

/// Nhận job `shop.ship` và event `shop.made`, không làm gì.
struct Quiet;

#[async_trait::async_trait]
impl JobHandler for Quiet {
    async fn run(&self, _: &JobContext) -> Result<(), Error> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl EventHandler for Quiet {
    async fn handle(&self, _: &Delivered) -> Result<(), Error> {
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

struct Shop(Arc<Mutex<Option<Outbox>>>);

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
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        context.job(JobRegistration::new("shop.ship", Arc::new(Quiet)))?;
        context.subscribe(Subscription::new("shop.made", Arc::new(Quiet)))?;
        Ok(())
    }
}

async fn insert_item(tenant: &TenantContext, name: &str) {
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

const PLATFORM: [&str; 3] =
    ["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"];

pub(crate) struct World {
    pub(crate) app: TestApp,
    outbox: Outbox,
}

pub(crate) async fn world(test: &TestDatabase) -> World {
    let slot = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        // TTL cache ngắn để mọi chỗ đọc khách thấy trạng thái mới sớm.
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Shop(slot.clone()))
        .tenant("a")
        .tenant("b")
        .placement("spare")
        .user("platform", 1, &PLATFORM)
        .build()
        .await
        .unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    World { app, outbox }
}

impl World {
    pub(crate) async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.registry().invalidate(self.app.tenant(slug).await.unwrap().id());
        self.app.tenant(slug).await.unwrap()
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
}
