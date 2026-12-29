//! Thứ đi theo dữ liệu mà không nằm trọn trong nhánh: danh mục và hồ sơ dùng chung đặt ở nút trên, lệnh chặn áp từ trên
//! xuống, thứ nhiều bản ghi cùng dùng, và việc hẹn giờ. Module mẫu `library` khai mỗi kiểu một bảng.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, HelperTable, Index, Plan, Table};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::TablePolicy;
use std::sync::{Arc, Mutex};

mod apart;
mod due;

const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

struct CreateLibrary;

impl autoxide_kernel::migration::Migration for CreateLibrary {
    fn name(&self) -> &'static str {
        "m0001_library"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("library_category")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "id"]),
        );
        // Cây có khoá ngoại tới chính nó: dòng con chép trước dòng cha thì database từ chối.
        plan.create_table(
            Table::new("library_shelf")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::string_len("name", 100))
                .foreign_key(
                    ForeignKey::new("library_shelf_parent_fk")
                        .from("library_shelf", ["parent_id"])
                        .to("library_shelf", ["id"]),
                ),
        );
        // Cũng cây, khoá chính và khoá ngoại ghép với `tenant_id`.
        plan.create_table(
            Table::new("library_bay")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::uuid_null("replaces_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "id"])
                .foreign_key(
                    ForeignKey::new("library_bay_parent_fk")
                        .from("library_bay", ["tenant_id", "parent_id"])
                        .to("library_bay", ["tenant_id", "id"]),
                )
                .foreign_key(
                    ForeignKey::new("library_bay_replaces_fk")
                        .from("library_bay", ["tenant_id", "replaces_id"])
                        .to("library_bay", ["tenant_id", "id"]),
                ),
        );
        plan.create_index(
            Index::unique("library_category_name_unique")
                .on("library_category", ["tenant_id", "org_id", "name"]),
        );
        plan.create_table(
            Table::new("library_media")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "id"]),
        );
        for (table, parent) in
            [("library_category_label", "category_id"), ("library_media_link", "media_id")]
        {
            plan.create_table(
                Table::new(table)
                    .column(schema::uuid("tenant_id"))
                    .column(schema::uuid("id"))
                    .column(schema::uuid(parent))
                    .column(schema::string_len("name", 100))
                    .primary_key(["tenant_id", "id"]),
            );
        }
        for table in ["library_author", "library_block"] {
            plan.create_table(
                Table::new(table)
                    .column(schema::uuid("tenant_id"))
                    .column(schema::uuid("id"))
                    .column(schema::uuid_null("org_id"))
                    .column(schema::string_len("name", 100))
                    .primary_key(["tenant_id", "id"]),
            );
        }
        plan.create_table(
            Table::new("library_book")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("category_id"))
                .column(schema::uuid_null("author_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("library_media_use")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("record", 200))
                .column(schema::uuid("media_id"))
                .primary_key(["tenant_id", "record", "media_id"]),
        );
        // Dòng về một bản ghi nêu bằng UUID trần, như lựa chọn riêng của một tài khoản.
        plan.create_table(
            Table::new("library_mark")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("record_id"))
                .column(schema::uuid_null("category_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "record_id"]),
        );
        autoxide_kernel::migration::helper_tables(plan, "library", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::migration::drop_helper_tables(plan, "library", HELPERS);
        for table in TABLES.into_iter().rev() {
            plan.drop_table(table);
        }
    }
}

const TABLES: [&str; 11] = [
    "library_category",
    "library_shelf",
    "library_bay",
    "library_media",
    "library_category_label",
    "library_media_link",
    "library_author",
    "library_block",
    "library_book",
    "library_media_use",
    "library_mark",
];

fn declared() -> Relocation {
    Relocation::new()
        .by_org(&["library_book", "library_shelf", "library_bay"])
        .shared_tree_from_above(
            "library_category",
            "parent_id",
            &[("library_book", "category_id"), ("library_mark", "category_id")],
        )
        .follow("library_category_label", "category_id", "library_category")
        .shared_from_above("library_author", &[("library_book", "author_id")])
        .binding_below(&["library_block"])
        .by_record("library_media_use", "record")
        .held_by("library_media", "library_media_use", "media_id")
        .table(
            "library_media_link",
            TablePolicy::FollowLeaving {
                parent_table: "library_media",
                column: "media_id",
                parent_column: "id",
            },
        )
        .by_record("library_mark", "record_id")
        .follow_jobs(PUBLISH, "book.id", "library_book")
        .copy_jobs(SCAN, "media_id", "library_media")
        .stay_jobs(&[REPORT])
        .ephemeral_jobs(&[SESSION])
}

const PUBLISH: &str = "library.publish";
const SCAN: &str = "library.scan";
const REPORT: &str = "library.report";
const SESSION: &str = "library.session";
const MYSTERY: &str = "library.mystery";

/// Các lần chạy: (loại, khách, lúc chạy).
type Runs = Arc<Mutex<Vec<(String, Uuid, Timestamp)>>>;

struct Library {
    relocation: Relocation,
    runs: Runs,
}

impl Library {
    fn new() -> (Self, Runs) {
        let runs = Runs::default();
        (Library { relocation: declared(), runs: runs.clone() }, runs)
    }
}

struct Note(Runs);

#[async_trait::async_trait]
impl JobHandler for Note {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref().unwrap().id().as_uuid();
        self.0.lock().unwrap().push((job.kind.clone(), tenant, Timestamp::now()));
        Ok(())
    }
}

impl Module for Library {
    fn manifest(&self) -> Manifest {
        Manifest::new("library", "")
            .migrations(|| vec![Box::new(CreateLibrary)])
            .relocation(self.relocation.clone())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        for kind in [PUBLISH, SCAN, REPORT, SESSION, MYSTERY] {
            context.job(JobRegistration::new(kind, Arc::new(Note(self.runs.clone()))))?;
        }
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct Publish {
    book: Book,
}

#[derive(serde::Serialize)]
struct Book {
    id: Uuid,
}

impl Job for Publish {
    const KIND: &'static str = PUBLISH;
}

#[derive(serde::Serialize)]
struct Scan {
    media_id: Uuid,
}

impl Job for Scan {
    const KIND: &'static str = SCAN;
}

macro_rules! empty_job {
    ($name:ident, $kind:expr) => {
        #[derive(serde::Serialize)]
        struct $name {}
        impl Job for $name {
            const KIND: &'static str = $kind;
        }
    };
}
empty_job!(Report, REPORT);
empty_job!(Session, SESSION);
empty_job!(Mystery, MYSTERY);

async fn queue<J: Job>(tenant: &TenantContext, job: &J, at: Timestamp, key: Option<&str>) {
    let mut options = EnqueueOptions::default().run_at(at);
    if let Some(key) = key {
        options = options.unique_key(key);
    }
    let write = tenant.db().begin_write().await.unwrap();
    JobQueue::new("library").enqueue(&write, tenant, job, options).await.unwrap();
    write.commit().await.unwrap();
}

/// Một dòng mới của `table` tên `name`; cột còn lại theo `columns`.
async fn row(tenant: &TenantContext, table: &str, name: &str, columns: &[(&str, Uuid)]) -> Uuid {
    let id = Uuid::now_v7();
    let mut names = vec!["tenant_id", "id", "name"];
    let mut values: Vec<sea_orm::Value> =
        vec![tenant.id().as_uuid().into(), id.into(), name.into()];
    for (column, value) in columns {
        names.push(column);
        values.push((*value).into());
    }
    insert(tenant.database(), table, &names, values).await;
    id
}

async fn uses(tenant: &TenantContext, record: &str, media: Uuid) {
    let values = vec![tenant.id().as_uuid().into(), record.into(), media.into()];
    let columns = ["tenant_id", "record", "media_id"];
    insert(tenant.database(), "library_media_use", &columns, values).await;
}

async fn mark(tenant: &TenantContext, record: Uuid, name: &str) {
    mark_in(tenant, record, name, None).await;
}

async fn mark_in(tenant: &TenantContext, record: Uuid, name: &str, category: Option<Uuid>) {
    let columns = ["tenant_id", "record_id", "name", "category_id"];
    let values = vec![tenant.id().as_uuid().into(), record.into(), name.into(), category.into()];
    insert(tenant.database(), "library_mark", &columns, values).await;
}

/// `name` hay `name@<nút>` của các dòng của khách trong `table`, theo thứ tự.
async fn named(tenant: &TenantContext, table: &str) -> Vec<String> {
    docs::names(tenant.database(), table, tenant.id()).await
}

async fn unit_of(tenant: &TenantContext, table: &str, id: Uuid) -> Option<Uuid> {
    let select = Query::select()
        .column(Alias::new("org_id"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "org_id").unwrap()
}

async fn all(tenant: &TenantContext) -> Vec<(&'static str, Vec<String>)> {
    let mut found = Vec::new();
    for table in TABLES.into_iter().filter(|table| *table != "library_media_use") {
        found.push((table, named(tenant, table).await));
    }
    found
}

async fn library_app(test: &TestDatabase, library: Library) -> TestApp {
    app_built(TestApp::builder(test).module(library), Shop::default()).await
}

async fn plan_of(app: &TestApp, input: &RelocationInput) -> Value {
    let service = app.api::<TenantRelocations>().unwrap();
    serde_json::to_value(service.plan(input, Language::En).await.unwrap()).unwrap()
}

fn warned<'a>(plan: &'a Value, code: &str) -> Vec<&'a str> {
    let warnings = plan["warnings"].as_array().unwrap();
    let found = warnings.iter().filter(|warning| warning["code"] == json!(code));
    found.map(|warning| warning["message"].as_str().unwrap()).collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn split_copies_only_the_shared_rows_the_branch_uses() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let root = a.id().as_uuid();
        let (north, south) = (seeded.north.as_uuid(), seeded.south.as_uuid());
        // Cây ở gốc: arts > music > jazz; science không ai trong nhánh dùng. Một mục của `north` nằm dưới `arts`.
        let arts = row(&a, "library_category", "arts", &[("org_id", root)]).await;
        let music =
            row(&a, "library_category", "music", &[("org_id", root), ("parent_id", arts)]).await;
        let jazz =
            row(&a, "library_category", "jazz", &[("org_id", root), ("parent_id", music)]).await;
        row(&a, "library_category", "science", &[("org_id", root)]).await;
        let everywhere = row(&a, "library_category", "everywhere", &[]).await;
        let local =
            row(&a, "library_category", "local", &[("org_id", north), ("parent_id", arts)]).await;
        let southern = row(&a, "library_category", "southern", &[("org_id", south)]).await;
        for (category, name) in [(jazz, "jazz-vi"), (local, "local-vi"), (southern, "southern-vi")]
        {
            row(&a, "library_category_label", name, &[("category_id", category)]).await;
        }
        let ann = row(&a, "library_author", "ann", &[("org_id", root)]).await;
        row(&a, "library_author", "bob", &[("org_id", root)]).await;
        let sam = row(&a, "library_author", "sam", &[("org_id", south)]).await;
        for (name, unit) in [("spam-root", root), ("spam-north", north), ("spam-south", south)] {
            row(&a, "library_block", name, &[("org_id", unit)]).await;
        }
        let global = row(&a, "library_block", "spam-global", &[]).await;
        let shop = seeded.north_shop.as_uuid();
        for (name, unit, category, author) in [
            ("blue", shop, jazz, ann),
            ("tales", north, local, ann),
            ("maps", north, everywhere, sam),
            ("coast", south, southern, sam),
        ] {
            let columns = [("org_id", unit), ("category_id", category), ("author_id", author)];
            row(&a, "library_book", name, &columns).await;
        }
        let before = all(&a).await;

        let plan = plan_of(&app, &split(seeded.north)).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let categories = table(&plan, "library_category");
        assert_eq!(categories["policy"], json!("shared_from_above"));
        // jazz, music, arts, everywhere được chép; local đi.
        assert_eq!((&categories["rows"], &categories["kept"]), (&json!(5), &json!(4)), "{plan}");
        let labels = table(&plan, "library_category_label");
        assert_eq!((&labels["rows"], &labels["kept"]), (&json!(2), &json!(1)), "{plan}");
        let authors = table(&plan, "library_author");
        assert_eq!((&authors["rows"], &authors["kept"]), (&json!(1), &json!(1)), "{plan}");
        let blocks = table(&plan, "library_block");
        assert_eq!((&blocks["rows"], &blocks["kept"]), (&json!(3), &json!(2)), "{plan}");
        // `maps` trỏ hồ sơ của nhánh `south`: không chép dữ liệu nhánh khác, kế hoạch nói ra.
        let elsewhere = warned(&plan, "relocation_shared_elsewhere");
        assert_eq!(elsewhere.len(), 1, "{elsewhere:?}");
        assert!(elsewhere[0].contains("1 row(s) of `library_book`"), "{elsewhere:?}");

        let moved = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        assert_eq!(
            named(&moved, "library_category").await,
            strings(&["arts", "everywhere", "jazz", "local", "music"])
        );
        assert_eq!(named(&moved, "library_category_label").await, ["jazz-vi", "local-vi"]);
        assert_eq!(named(&moved, "library_author").await, ["ann"]);
        assert_eq!(
            named(&moved, "library_block").await,
            ["spam-global", "spam-north", "spam-root"]
        );
        // Bản chép đứng ở nút gốc mới, dòng không thuộc nút nào vẫn vậy; khoá chính giữ nguyên.
        for (table, id) in [("library_category", jazz), ("library_author", ann)] {
            assert_eq!(unit_of(&moved, table, id).await, Some(north));
            assert_eq!(unit_of(&a, table, id).await, Some(root), "the source's row is untouched");
        }
        assert_eq!(unit_of(&moved, "library_block", global).await, None);
        assert_eq!(unit_of(&moved, "library_category", everywhere).await, None);
        // Khách nguồn: chỉ mất phần của nhánh.
        assert_eq!(
            named(&a, "library_category").await,
            strings(&["arts", "everywhere", "jazz", "music", "science", "southern"])
        );
        assert_eq!(named(&a, "library_category_label").await, ["jazz-vi", "southern-vi"]);
        assert_eq!(named(&a, "library_author").await, ["ann", "bob", "sam"]);
        assert_eq!(named(&a, "library_block").await, ["spam-global", "spam-root", "spam-south"]);

        // Gộp ngược: dòng hai bên cùng có giữ bản của khách nhận, mọi thứ như trước.
        let a = app.merge_tenant("a-north", "a", OrgId::from_uuid(root)).await.unwrap();
        assert_eq!(all(&a).await, before);
        assert_eq!(unit_of(&a, "library_category", jazz).await, Some(root));
        assert_eq!(unit_of(&a, "library_category", local).await, Some(north));
        assert_eq!(all(&moved).await.iter().map(|(_, rows)| rows.len()).sum::<usize>(), 0);
    })
    .await
    .unwrap();
}

/// Hai dòng từ các nút trên, hay một dòng ở trên và một dòng của nhánh, sẽ trùng khoá khi cùng đứng ở nút gốc mới: xung
/// đột trong kế hoạch. Dòng trùng xuất hiện sau kế hoạch: lượt thất bại, khách phục vụ lại, không gì đổi.
#[tokio::test]
async fn shared_rows_that_would_share_a_key_at_the_new_root_are_a_conflict() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let (root, north) = (a.id().as_uuid(), seeded.north.as_uuid());
        let shared = row(&a, "library_category", "news", &[("org_id", root)]).await;
        let columns = [("org_id", north), ("category_id", shared)];
        row(&a, "library_book", "paper", &columns).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        // Sau kế hoạch: nhánh có mục cùng tên.
        let own = row(&a, "library_category", "news", &[("org_id", north)]).await;
        let failed = service.run(started.id, "test").await.unwrap();
        assert_eq!(failed.state, "failed", "{failed:?}");
        assert!(failed.error.unwrap().starts_with("tenancy.relocation_rows_refused"));
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(named(&a, "library_category").await, ["news", "news"]);
        assert_eq!(unit_of(&a, "library_category", own).await, Some(north));

        let plan = plan_of(&app, &split(seeded.north)).await;
        assert_eq!(plan["ready"], json!(false));
        let conflict = &plan["conflicts"][0];
        assert_eq!(
            (&conflict["table"], &conflict["code"], &conflict["count"]),
            (&json!("library_category"), &json!("unique"), &json!(2)),
            "{plan}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn things_several_records_use_go_with_the_last_of_them() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let (north, south) = (seeded.north.as_uuid(), seeded.south.as_uuid());
        let going = row(&a, "library_book", "going", &[("org_id", north)]).await;
        let staying = row(&a, "library_book", "staying", &[("org_id", south)]).await;
        let mut media = Vec::new();
        for name in ["gone", "both", "kept", "loose", "page"] {
            let id = row(&a, "library_media", name, &[]).await;
            row(&a, "library_media_link", name, &[("media_id", id)]).await;
            media.push(id);
        }
        let [gone, both, kept, _, page] = media.as_slice() else { panic!() };
        let (going_key, staying_key) =
            (format!("library.book:{going}"), format!("library.book:{staying}"));
        uses(&a, &going_key, *gone).await;
        uses(&a, &going_key, *both).await;
        uses(&a, &staying_key, *both).await;
        uses(&a, &staying_key, *kept).await;
        // Bản ghi không mang UUID: không ai biết nó đi hay ở.
        uses(&a, "library.page:home", *page).await;
        mark(&a, going, "going").await;
        mark(&a, staying, "staying").await;
        let at = Timestamp::now() + Duration::from_hours(9);
        for media in [gone, both, kept] {
            queue(&a, &Scan { media_id: *media }, at, None).await;
        }

        let plan = plan_of(&app, &split(seeded.north)).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let row_of = |name: &str| {
            let table = table(&plan, name);
            (table["rows"].as_u64().unwrap(), table["kept"].as_u64().unwrap())
        };
        assert_eq!(row_of("library_media"), (2, 1), "{plan}");
        assert_eq!(row_of("library_media_use"), (2, 0), "{plan}");
        assert_eq!(row_of("library_media_link"), (1, 0), "{plan}");
        assert_eq!(row_of("library_mark"), (1, 0), "{plan}");
        assert_eq!(warned(&plan, "relocation_records_unknown").len(), 1, "{plan}");

        let moved = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        assert_eq!(named(&moved, "library_media").await, ["both", "gone"]);
        assert_eq!(named(&moved, "library_media_link").await, ["gone"]);
        assert_eq!(named(&moved, "library_mark").await, ["going"]);
        assert_eq!(count(moved.database(), "library_media_use", moved.id()).await, 2);
        // Việc chỉ chuẩn bị bản riêng của mỗi khách: bản chép mang theo bản sao của việc đó.
        assert_eq!(count(moved.database(), "library_jobs", moved.id()).await, 2);
        assert_eq!(count(a.database(), "library_jobs", a.id()).await, 2);
        assert_eq!(named(&a, "library_media").await, ["both", "kept", "loose", "page"]);
        assert_eq!(named(&a, "library_media_link").await, ["both", "kept", "loose", "page"]);
        assert_eq!(named(&a, "library_mark").await, ["staying"]);
        assert_eq!(count(a.database(), "library_media_use", a.id()).await, 3);

        // Việc ở khách nguồn xong trước, bản sao ở khách mới còn chờ: gộp ngược vẫn chạy.
        let finished = Query::update()
            .table(Alias::new("library_jobs"))
            .value(Alias::new("completed_at"), Timestamp::now())
            .to_owned();
        a.database().write().execute(&finished).await.unwrap();
        let a = app.merge_tenant("a-north", "a", OrgId::from_uuid(a.id().as_uuid())).await.unwrap();
        assert_eq!(named(&a, "library_media").await, ["both", "gone", "kept", "loose", "page"]);
        assert_eq!(count(moved.database(), "library_jobs", moved.id()).await, 0);
    })
    .await
    .unwrap();
}

/// Dòng nêu bản ghi đi kéo theo một mục dùng chung; dòng nêu chính mục đó, và thứ gắn vào nó, cũng phải đi.
#[tokio::test]
async fn what_a_named_record_brings_along_brings_its_own_things() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let root = a.id().as_uuid();
        let going = row(&a, "library_book", "going", &[("org_id", seeded.north.as_uuid())]).await;
        let news = row(&a, "library_category", "news", &[("org_id", root)]).await;
        let cover = row(&a, "library_media", "cover", &[]).await;
        mark_in(&a, going, "book", Some(news)).await;
        mark(&a, news, "category").await;
        uses(&a, &format!("library.category:{news}"), cover).await;
        let moved = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        for side in [&moved, &a] {
            assert_eq!(named(side, "library_category").await, ["news"]);
            assert_eq!(named(side, "library_media").await, ["cover"]);
        }
        assert_eq!(named(&moved, "library_mark").await, ["book", "category"]);
        assert_eq!(named(&a, "library_mark").await, ["category"]);
    })
    .await
    .unwrap();
}

/// Mỗi việc hẹn giờ chạy đúng một lần, đúng giờ, ở khách giữ bản ghi của nó, qua cả tách lẫn gộp; bước nào của lượt
/// cũng chạy lại được sau khi tiến trình chết.
#[tokio::test]
async fn waiting_jobs_run_once_where_their_record_is() {
    TestDatabase::run(async |test| {
        let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
        test.clock().set(start);
        let (library, runs) = Library::new();
        let app = library_app(test, library).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let (north, south) = (seeded.north.as_uuid(), seeded.south.as_uuid());
        let going = row(&a, "library_book", "going", &[("org_id", north)]).await;
        let staying = row(&a, "library_book", "staying", &[("org_id", south)]).await;
        let at = start + Duration::from_hours(9);
        queue(&a, &Publish { book: Book { id: going } }, at, Some("publish:going")).await;
        queue(&a, &Publish { book: Book { id: staying } }, at, None).await;
        queue(&a, &Publish { book: Book { id: Uuid::now_v7() } }, at, None).await;
        queue(&a, &Report {}, at, Some("report")).await;
        queue(&a, &Session {}, at, None).await;
        queue(&a, &Mystery {}, at, None).await;

        let plan = plan_of(&app, &split(seeded.north)).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        assert_eq!(table(&plan, "library_jobs")["scheduled"], json!(1), "{plan}");
        let undeclared = warned(&plan, "relocation_jobs_undeclared");
        assert_eq!(undeclared.len(), 1, "{plan}");
        assert!(undeclared[0].contains("`library.mystery` (1)"), "{undeclared:?}");

        // Từng bước, mỗi bước chạy hai lần: lần sau như tiến trình chết trước khi lưu trạng thái.
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        step_twice(&app, started.id).await;
        let moved = tenant(&app, "a-north").await;
        assert_eq!(count(moved.database(), "library_jobs", moved.id()).await, 1);
        assert_eq!(count(a.database(), "library_jobs", a.id()).await, 5);

        // Gộp ngược: bản ghi về cùng việc của nó; việc của cả khách trùng khoá với việc khách nhận đang chờ thì không
        // chạy hai lần; việc chưa khai không sang.
        queue(&moved, &Report {}, at, Some("report")).await;
        queue(&moved, &Report {}, at, Some("report-north")).await;
        queue(&moved, &Session {}, at, None).await;
        queue(&moved, &Mystery {}, at, None).await;
        let root = OrgId::from_uuid(a.id().as_uuid());
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let plan = plan_of(&app, &merge(root)).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        assert_eq!(table(&plan, "library_jobs")["scheduled"], json!(3), "{plan}");
        assert_eq!(warned(&plan, "relocation_jobs_undeclared").len(), 1, "{plan}");
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        step_twice(&app, started.id).await;
        // Còn lại ở khách bị gộp: việc trùng, việc tạm, việc chưa khai; dead-letter, không bao giờ chạy.
        assert_eq!(count(moved.database(), "library_jobs", moved.id()).await, 3);

        assert!(runs.lock().unwrap().is_empty(), "nothing runs before its time");
        test.clock().set(at + Duration::from_secs(1));
        while app.run_jobs().await.unwrap() > 0 {}
        test.clock().advance(Duration::from_hours(48));
        while app.run_jobs().await.unwrap() > 0 {}
        let runs = runs.lock().unwrap();
        let of = |kind: &str| runs.iter().filter(|(ran, ..)| ran == kind).count();
        assert_eq!((of(PUBLISH), of(REPORT), of(SESSION), of(MYSTERY)), (3, 2, 1, 1), "{runs:?}");
        for (kind, tenant, ran) in runs.iter() {
            assert_eq!((*tenant, *ran), (a.id().as_uuid(), at + Duration::from_secs(1)), "{kind}");
        }
    })
    .await
    .unwrap();
}

/// Bảng dạng cây có khoá ngoại tới chính nó, nhiều dòng hơn một lô, dòng con nằm trước dòng cha: chép từng tầng.
#[tokio::test]
async fn a_tree_with_a_foreign_key_to_itself_is_copied_from_the_top() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let north = seeded.north.as_uuid();
        let trees = ["library_shelf", "library_bay"];
        for tree in trees {
            for number in 0..130 {
                row(&a, tree, &format!("low-{number}"), &[("org_id", north)]).await;
            }
            let top = row(&a, tree, "top", &[("org_id", north)]).await;
            let under = Query::update()
                .table(Alias::new(tree))
                .value(Alias::new("parent_id"), top)
                .and_where(Expr::col(Alias::new("id")).ne(top))
                .to_owned();
            a.database().write().execute(&under).await.unwrap();
        }
        // Khoá thứ hai: mọi dòng đầu thay một dòng nằm sau hơn một lô, không cùng tầng nếu chỉ xét khoá đầu.
        let last = row(&a, "library_bay", "last", &[("org_id", north)]).await;
        let replaces = Query::update()
            .table(Alias::new("library_bay"))
            .value(Alias::new("replaces_id"), last)
            .and_where(Expr::col(Alias::new("id")).ne(last))
            .to_owned();
        a.database().write().execute(&replaces).await.unwrap();
        let moved = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        for tree in trees {
            let rows = if tree == "library_bay" { 132 } else { 131 };
            assert_eq!(count(moved.database(), tree, moved.id()).await, rows, "{tree}");
            assert_eq!(count(a.database(), tree, a.id()).await, 0, "{tree}");
        }
        app.merge_tenant("a-north", "a", OrgId::from_uuid(a.id().as_uuid())).await.unwrap();
        for tree in trees {
            let rows = if tree == "library_bay" { 132 } else { 131 };
            assert_eq!(count(a.database(), tree, a.id()).await, rows, "{tree}");
        }
    })
    .await
    .unwrap();
}

/// Chạy lượt `run` tới hết; sau mỗi bước, trạng thái lùi về trước bước đó và bước chạy lại.
async fn step_twice(app: &TestApp, run: Uuid) {
    let service = app.api::<TenantRelocations>().unwrap();
    let mut state = service.get(run).await.unwrap().state;
    while state != "done" {
        let next = service.step(run, "first").await.unwrap().state;
        // Bước đóng băng ghi event cho khách nguồn: chạy lại nó thì phải giao event trước, `lifecycle.rs` kiểm riêng.
        // Bước chuyển đổi trạng thái khách và trạng thái lượt trong cùng một transaction: không có lúc nào chỉ một bên đổi.
        if state == "planned" || state == "verified" {
            state = next;
            continue;
        }
        docs::rewind(app, run, &state).await;
        let again = service.step(run, "second").await.unwrap();
        assert_eq!(again.state, next, "{again:?}");
        state = next;
    }
}

#[tokio::test]
async fn job_of_a_failed_run_stays_where_it_was() {
    TestDatabase::run(async |test| {
        let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
        test.clock().set(start);
        let (library, runs) = Library::new();
        let app = library_app(test, library).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let north = seeded.north.as_uuid();
        let root = a.id().as_uuid();
        let shared = row(&a, "library_category", "news", &[("org_id", root)]).await;
        let book =
            row(&a, "library_book", "book", &[("org_id", north), ("category_id", shared)]).await;
        let at = start + Duration::from_hours(1);
        queue(&a, &Publish { book: Book { id: book } }, at, None).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        row(&a, "library_category", "news", &[("org_id", north)]).await;
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "failed");
        test.clock().set(at);
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(*runs.lock().unwrap(), [(PUBLISH.to_owned(), root, at)]);
    })
    .await
    .unwrap();
}

/// Testkit nêu loại job không ai khai, và lỗi khai báo hiện lúc khởi động.
#[tokio::test]
async fn undeclared_jobs_are_named_by_the_testkit() {
    TestDatabase::run(async |test| {
        let app = library_app(test, Library::new().0).await;
        let violations = autoxide_testkit::relocation_violations(&app).await.unwrap();
        let ours: Vec<&String> =
            violations.iter().filter(|violation| violation.contains("library.")).collect();
        assert_eq!(ours.len(), 1, "{violations:?}");
        assert!(ours[0].contains("`library.mystery`"), "{ours:?}");
    })
    .await
    .unwrap();
    for (relocation, wrong) in [
        (declared().stay_jobs(&["shop.sell"]), "shop.sell"),
        (declared().follow_jobs(MYSTERY, "id", "library_room"), "library_room"),
        (declared().stay_jobs(&[PUBLISH]), "two relocation policies"),
    ] {
        TestDatabase::run(async |test| {
            let library = Library { relocation: relocation.clone(), runs: Runs::default() };
            let refused = TestApp::builder(test).module(library).build().await;
            let refused = refused.err().expect("the declaration is refused").to_string();
            assert!(refused.contains(wrong), "{refused}");
        })
        .await
        .unwrap();
    }
}
