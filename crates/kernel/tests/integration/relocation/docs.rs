//! Module mẫu `docs` cho các bài khai bảng (`undeclared`) và thu hẹp (`narrow`): đủ dạng bảng một module có thể có, dữ
//! liệu mẫu, và cách chạy lượt gộp tới từng bước.

use super::*;
use autoxide_kernel::db::{TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, Index, Plan, Table};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::{CombineRow, OnSplit, Relocation};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

pub(super) const HELPERS: &[HelperTable] =
    &[HelperTable::Events, HelperTable::Jobs, HelperTable::Throttle];

pub(super) struct CreateDocs;

impl autoxide_kernel::migration::Migration for CreateDocs {
    fn name(&self) -> &'static str {
        "m0001_docs"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("docs_page")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::string_len("name", 100)),
        );
        // Con, cháu, thành phần của trang chủ: id cha không khoá ngoại, `parent_id` là cột trỏ cha.
        for table in ["docs_revision", "docs_comment"] {
            plan.create_table(
                Table::new(table)
                    .column(schema::pk_uuid("id"))
                    .column(schema::uuid("tenant_id"))
                    .column(schema::uuid("parent_id"))
                    .column(schema::string_len("name", 100)),
            );
        }
        plan.create_table(
            Table::new("docs_tag")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 100)),
        );
        plan.create_table(
            Table::new("docs_page_tag")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("page_id"))
                .column(schema::uuid("tag_id"))
                .primary_key(["tenant_id", "page_id", "tag_id"]),
        );
        plan.create_table(
            Table::new("docs_state")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id"]),
        );
        plan.create_table(
            Table::new("docs_totals")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::big_integer("published"))
                .primary_key(["tenant_id"]),
        );
        plan.create_table(
            Table::new("docs_home")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 100)),
        );
        plan.create_index(Index::unique("docs_home_tenant_unique").on("docs_home", ["tenant_id"]));
        // Khối không thuộc trang chủ nào (`parent_id` trống) thì không đi theo dòng nào.
        for table in ["docs_home_block", "docs_home_item"] {
            plan.create_table(
                Table::new(table)
                    .column(schema::pk_uuid("id"))
                    .column(schema::uuid("tenant_id"))
                    .column(schema::uuid_null("parent_id"))
                    .column(schema::string_len("name", 100)),
            );
        }
        // Con của bảng được gộp, khoá chính chứa id cha (không khoá ngoại): module trỏ lại dòng thì khoá của nó đổi.
        plan.create_table(
            Table::new("docs_totals_part")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("totals_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "totals_id", "name"]),
        );
        plan.create_table(
            Table::new("docs_draft")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 100)),
        );
        autoxide_kernel::migration::helper_tables(plan, "docs", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::migration::drop_helper_tables(plan, "docs", HELPERS);
        for table in [
            "docs_draft",
            "docs_totals_part",
            "docs_home_item",
            "docs_home_block",
            "docs_home",
            "docs_totals",
            "docs_state",
            "docs_page_tag",
            "docs_tag",
            "docs_comment",
            "docs_revision",
            "docs_page",
        ] {
            plan.drop_table(table);
        }
    }
}

/// Các bảng mà kernel không thể chắc đi theo thế nào.
pub(super) const UNSURE: &str = "docs_revision, docs_comment, docs_tag, docs_page_tag, docs_state, docs_totals, docs_home, \
                      docs_home_block, docs_home_item, docs_totals_part, docs_draft";

pub(super) type Declare = fn(Arc<AddTotals>) -> Relocation;

pub(super) struct Docs {
    declare: Declare,
    pub(super) totals: Arc<AddTotals>,
}

impl Docs {
    pub(super) fn new(declare: Declare) -> Self {
        Docs { declare, totals: Arc::default() }
    }
}

impl Module for Docs {
    fn manifest(&self) -> Manifest {
        Manifest::new("docs", "")
            .migrations(|| vec![Box::new(CreateDocs)])
            .relocation((self.declare)(self.totals.clone()))
    }
}

/// Khai đủ, chỉ bằng phần ổn định của hợp đồng.
pub(super) fn declared(totals: Arc<AddTotals>) -> Relocation {
    Relocation::new()
        .by_org(&["docs_page"])
        .follow("docs_revision", "parent_id", "docs_page")
        .follow("docs_comment", "parent_id", "docs_revision")
        .follow("docs_page_tag", "page_id", "docs_page")
        .referenced("docs_tag", "docs_page_tag", "tag_id")
        .one_per_tenant(&["docs_state"], OnSplit::Copy)
        .one_per_tenant_combined("docs_totals", OnSplit::Stay, totals)
        .follow("docs_totals_part", "totals_id", "docs_totals")
        .one_per_tenant(&["docs_home"], OnSplit::Stay)
        .follow("docs_home_block", "parent_id", "docs_home")
        .follow("docs_home_item", "parent_id", "docs_home_block")
        .ephemeral(&["docs_draft"])
}

// Test của kernel không khai được record cho bảng của module khác `kernel`: SQL viết tay thay cho `find::<Totals>()`.
// Handle của khách tự điền `:tenant`.
pub(super) const TOTALS: &str = "SELECT id, published FROM docs_totals WHERE tenant_id = :tenant";

/// Cộng dồn tổng của khách bị gộp vào khách nhận, trỏ phần của nó sang dòng của khách nhận (phần trùng tên thì xoá);
/// đếm số lần được gọi; lỗi theo `fail` (1: từ chối, 2: lỗi máy chủ).
#[derive(Default)]
pub(super) struct AddTotals {
    pub(super) calls: AtomicUsize,
    pub(super) fail: AtomicU8,
}

#[autoxide_kernel::async_trait]
impl CombineRow for AddTotals {
    async fn combine(&self, merged: &TenantLatest<'_>, receiving: &TenantTx) -> Result<(), Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Handle của khách nào chỉ thấy dòng của khách đó, dù mỗi database có dòng của nhiều khách.
        let from = merged.sql(TOTALS).all::<(Uuid, i64)>().await?;
        let into = receiving.sql(TOTALS).all::<(Uuid, i64)>().await?;
        let ([(from_id, from)], [(into_id, into)]) = (from.as_slice(), into.as_slice()) else {
            return Err(Error::internal(format!("one row each: {from:?} {into:?}")));
        };
        receiving
            .sql("UPDATE docs_totals SET published = :sum WHERE tenant_id = :tenant")
            .bind("sum", from + into)
            .execute()
            .await?;
        receiving
            .sql(
                "DELETE FROM docs_totals_part WHERE tenant_id = :tenant AND totals_id = :from AND name IN \
                 (SELECT name FROM docs_totals_part WHERE tenant_id = :tenant AND totals_id = :into)",
            )
            .bind("from", *from_id)
            .bind("into", *into_id)
            .execute()
            .await?;
        receiving
            .sql(
                "UPDATE docs_totals_part SET totals_id = :into WHERE tenant_id = :tenant AND totals_id = :from",
            )
            .bind("from", *from_id)
            .bind("into", *into_id)
            .execute()
            .await?;
        match self.fail.load(Ordering::SeqCst) {
            1 => Err(Error::conflict("docs.totals_frozen", "The totals are closed.")),
            2 => Err(Error::internal("the database went away")),
            // Nuốt lỗi của database (dòng thứ hai của khách): Postgres hỏng cả transaction, SQLite thì không.
            3 => {
                let again =
                    "INSERT INTO docs_totals (tenant_id, id, published) VALUES (:tenant, :id, 1)";
                let refused = receiving.sql(again).bind("id", Uuid::now_v7()).execute().await;
                assert!(refused.is_err());
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

pub(super) async fn docs_app(test: &TestDatabase, docs: Docs) -> TestApp {
    app_built(TestApp::builder(test).module(docs), Shop::default()).await
}

pub(super) async fn add(
    database: &Database,
    table: &str,
    tenant: Uuid,
    parent: Option<Uuid>,
    name: &str,
) -> Uuid {
    let id = Uuid::now_v7();
    let mut columns = vec!["id", "tenant_id", "name"];
    let mut values: Vec<sea_orm::Value> = vec![id.into(), tenant.into(), name.into()];
    if let Some(parent) = parent {
        columns.push(if table == "docs_page" { "org_id" } else { "parent_id" });
        values.push(parent.into());
    }
    insert(database, table, &columns, values).await;
    id
}

/// Một trang ở nút `org`: hai bản, mỗi bản một bình luận, một nhãn `tag`.
pub(super) async fn page(database: &Database, tenant: Uuid, org: OrgId, name: &str, tag: Uuid) {
    let page = add(database, "docs_page", tenant, Some(org.as_uuid()), name).await;
    for version in ["v1", "v2"] {
        let name = format!("{name}-{version}");
        let revision = add(database, "docs_revision", tenant, Some(page), &name).await;
        add(database, "docs_comment", tenant, Some(revision), &name).await;
    }
    let link = vec![tenant.into(), page.into(), tag.into()];
    insert(database, "docs_page_tag", &["tenant_id", "page_id", "tag_id"], link).await;
}

/// Tổng của khách, gồm phần chung tên `shared` và một phần riêng mang số của nó.
pub(super) async fn totals(database: &Database, tenant: Uuid, published: i64) {
    let id = Uuid::now_v7();
    let row = vec![tenant.into(), id.into(), published.into()];
    insert(database, "docs_totals", &["tenant_id", "id", "published"], row).await;
    for name in ["shared".to_owned(), format!("part-{published}")] {
        let row = vec![tenant.into(), id.into(), name.into()];
        insert(database, "docs_totals_part", &["tenant_id", "totals_id", "name"], row).await;
    }
}

/// Các phần của tổng của khách, kèm số phần không trỏ dòng tổng nào của khách đó.
pub(super) async fn parts(database: &Database, tenant: TenantId) -> (Vec<String>, usize) {
    let column = |table: &str, column: &str| {
        Query::select()
            .column(Alias::new(column))
            .from(Alias::new(table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .to_owned()
    };
    let ids = database.write().query_all(&column("docs_totals", "id")).await.unwrap();
    let ids: Vec<Uuid> = ids.iter().map(|row| row.try_get("", "id").unwrap()).collect();
    let parents = column("docs_totals_part", "totals_id");
    let parents = database.write().query_all(&parents).await.unwrap();
    let parents = parents.iter().map(|row| row.try_get::<Uuid>("", "totals_id").unwrap());
    let orphans = parents.filter(|parent| !ids.contains(parent)).count();
    (names(database, "docs_totals_part", tenant).await, orphans)
}

pub(super) async fn state(database: &Database, tenant: Uuid, name: &str) {
    insert(database, "docs_state", &["tenant_id", "name"], vec![tenant.into(), name.into()]).await;
}

pub(super) async fn published(database: &Database, tenant: TenantId) -> Vec<i64> {
    let select = Query::select()
        .column(Alias::new("published"))
        .from(Alias::new("docs_totals"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    let rows = database.write().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get("", "published").unwrap()).collect()
}

/// Tên của các dòng của khách `tenant` trong `table`, theo thứ tự.
pub(super) async fn names(database: &Database, table: &str, tenant: TenantId) -> Vec<String> {
    let select = Query::select()
        .column(Alias::new("name"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .order_by(Alias::new("name"), sea_orm::Order::Asc)
        .to_owned();
    let rows = database.write().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get("", "name").unwrap()).collect()
}

/// Khách `a` đủ dữ liệu của `docs`: trang ở hai nút của nhánh `north` và ở `south`, ba nhãn (một nhãn không ai dùng).
pub(super) async fn seed_docs(app: &TestApp, seeded: &Seeded) {
    let a = tenant(app, "a").await;
    let (db, t) = (a.database(), a.id().as_uuid());
    let shared = add(db, "docs_tag", t, None, "shared").await;
    let southern = add(db, "docs_tag", t, None, "southern").await;
    add(db, "docs_tag", t, None, "unused").await;
    page(db, t, seeded.north, "north", shared).await;
    page(db, t, seeded.north_shop, "shop", shared).await;
    page(db, t, seeded.south, "south", southern).await;
    state(db, t, "a-state").await;
    totals(db, t, 100).await;
    let home = add(db, "docs_home", t, None, "a-home").await;
    add(db, "docs_home_block", t, Some(home), "a-block").await;
    add(db, "docs_draft", t, None, "a-draft").await;
    // Khách không liên quan trên cùng database: không gì của nó được đổi.
    let b = tenant(app, "b").await;
    state(b.database(), b.id().as_uuid(), "b-state").await;
    totals(b.database(), b.id().as_uuid(), 9).await;
}

/// Lượt gộp `a-north` vào `a` chạy từng bước tới trạng thái `until`; trả ID lượt.
pub(super) async fn merge_until(app: &TestApp, until: &str) -> Uuid {
    let service = app.api::<TenantRelocations>().unwrap();
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    let root = OrgId::from_uuid(tenant(app, "a").await.id().as_uuid());
    let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
    while service.step(started.id, "test").await.unwrap().state != until {}
    started.id
}

/// Trạng thái đã lưu của lượt lùi về `state`: tiến trình chết sau khi bước commit ở đích, trước khi lưu trạng thái.
pub(super) async fn rewind(app: &TestApp, run: Uuid, state: &str) {
    let update = Query::update()
        .table(Alias::new("kernel_relocations"))
        .value(Alias::new("state"), state)
        .and_where(Expr::col(Alias::new("id")).eq(run))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
}
