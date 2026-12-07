# Nâng module từ 0.21 lên 1.0

Cho người viết module Autoxide trong repo riêng và đã build nó trên **0.21** (bản cuối trước hợp đồng 1.0). Giữa
0.21 và 1.0, hợp đồng module được sắp lại một lần để sau đó đứng yên: module nay chạm database, HTTP, OpenAPI, kiểm
đầu vào, migration và thời gian **chỉ qua các lớp của chính kernel**, và tự khai báo ở một chỗ. Không mục nào ở đây
đổi điều module làm cho người dùng; chỉ đổi cách code nói ra điều đó.

English: [`UPGRADING-1.0.md`](UPGRADING-1.0.md). Từ các bản sau, hướng dẫn chung là
[`guides/upgrading-modules.vi.md`](guides/upgrading-modules.vi.md); luật của hợp đồng ở
[`COMPATIBILITY.vi.md`](COMPATIBILITY.vi.md).

Lệnh `cargo autoxide upgrade` in đường dẫn tới mục của bản tiếng Anh (`#dependencies`, `#module-trait`…); các mục
dưới đây cùng thứ tự, tên tiếng Anh ghi trong ngoặc.

## Cách nhanh

1. Commit việc đang làm, để `git diff` cho thấy đúng phần việc nâng cấp đã đổi.
2. Đổi tag của ba crate core cùng lúc trong `Cargo.toml` của workspace (`autoxide`, `autoxide-kernel`,
   `autoxide-testkit`), và phiên bản Rust (`rust-toolchain.toml`) theo bản mới.
3. Cài lệnh `cargo autoxide` của bản **mới** rồi chạy ở gốc repo:

   ```bash
   cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
   cargo autoxide upgrade            # --dry-run để chỉ xem
   cargo fmt --all
   ```

   Lệnh làm mọi sửa đổi có đúng một đáp án ([bảng dưới](#công-cụ-đổi-những-gì)) và in từng chỗ phải tự sửa dạng
   `file:dòng: [upgrade:<mục>] …`, kèm đường dẫn tới mục giải thích của hướng dẫn này.
4. `cargo check --workspace --all-targets`, rồi sửa phần còn lại theo từng mục. Lỗi biên dịch bạn sẽ thấy được
   trích trong từng mục.
5. Chạy lại `cargo autoxide upgrade` tới khi nó không liệt kê gì (lần chạy sau khi đã viết lại entity cũng bỏ
   `sea-orm` khỏi `Cargo.toml`), rồi `cargo autoxide check` (luật mã nguồn của
   core) và test trên **cả** SQLite lẫn PostgreSQL (`./check.sh` của repo sinh ra).

Thứ tự các mục là thứ tự giữ cho lỗi biên dịch ngắn: phụ thuộc, rồi cách module khai báo mình, rồi HTTP, rồi
database.

### Công cụ đổi những gì

| 0.21 | 1.0 |
| --- | --- |
| `#[async_trait::async_trait]`, `use async_trait::async_trait` | `#[autoxide_kernel::async_trait]`, `use autoxide_kernel::async_trait` |
| `utoipa::ToSchema`, `utoipa::IntoParams` (import và `#[derive]`) | `autoxide_kernel::http::Schema`, `autoxide_kernel::http::Params` |
| `validator::Validate` | `autoxide_kernel::http::Validate` |
| `axum::extract::{Path, Query, State}` | `autoxide_kernel::http::{Path, Query, State}` |
| `axum::http::HeaderMap` | `autoxide_kernel::http::Headers` (đọc mục [bộ nối](#bộ-nối-connectors)) |
| `#[utoipa::path(…, extensions(("x-permissions" = json!(["a.b"]))), operation_id = "f", security(("bearer" = [])), …)]` | `#[endpoint(…, permission = "a.b", …)]` (`json!([])` → `signed_in`, `x-public` → `public`, `x-approval` → `approval = "agent"`) |
| `OpenApiRouter::new().routes(routes!(a, b)).routes(routes!(c))` | `routes![a, b, c]` |
| `.routes(routes!(x))` trên một router | `.merge(routes![x])` |
| `-> Result<StatusCode, Error>` chỉ trả `StatusCode::NO_CONTENT` | `-> Result<NoContent, Error>`, `Ok(NoContent)` |
| `context.outbox()?`, `context.jobs()`, `context.entitlements()`… | `context.kernel::<Outbox>()?`, `context.kernel::<JobQueue>()?`… |
| `context.personal_data(x)?`, `context.work_source(x)?`… | `context.contribute::<dyn PersonalData>(x)?`… |
| `autoxide_kernel::{sms, payment, blocks, sync, …}` và phần nâng cao của `tenancy` | `autoxide_kernel::unstable::…`, và feature `unstable` trong `Cargo.toml` ([hạng thử nghiệm](#hạng-thử-nghiệm-unstable-tier)) |
| `autoxide_kernel::sms::PhoneNumber` | `autoxide_kernel::unstable::phone::PhoneNumber` |
| `autoxide_kernel::bench_seed` | `autoxide_testkit::bench_seed` |
| `jiff::SignedDuration`, `autoxide_kernel::time::SignedDuration` | `autoxide_kernel::time::Duration` |
| Trong test: `axum::http::StatusCode`, `response.status()` | `autoxide_testkit::http::StatusCode`, `response.status_code()` |
| Trong test: `schema_snapshot(database.write())` | `schema_snapshot(database)` |
| `Cargo.toml`: `async-trait`, `axum`, `sea-orm`, `sea-query`, `utoipa`, `utoipa-axum`, `validator`, `jiff` | bỏ khi không còn code nào của crate nhắc tới |
| `Cargo.toml` của crate module | thêm `[package.metadata.autoxide] module = "<tên>"` |
| Không có `.cargo/config.toml` | tạo, với cờ build SQLite |

Mọi thứ khác ở các mục dưới. Công cụ đọc văn bản, không đọc kiểu: chạy xong thì trình biên dịch là trọng tài. Import nó thêm là mỗi đường dẫn một câu `use`; muốn gom thì gom tay (`cargo fmt` không gom). Nếu
nó đổi sai, `git diff` cho thấy và `git checkout -- <file>` hoàn lại — và xin mở issue kèm đoạn code.

## Phụ thuộc (dependencies)

**Đổi gì.** Kernel bọc các thư viện bên dưới (`sea-orm`, `sea-query`, `sqlx`, `axum`, `http`, `tower`, `utoipa`,
`validator`, `jiff`, `async-trait`); module không nhắc tới chúng nữa, nên core nâng chúng lên bản lớn mới mà không làm
vỡ module của bạn. `cargo autoxide check` từ chối module còn phụ thuộc một trong số đó (luật `wrapped-libraries`).

```toml
# 0.21
[dependencies]
async-trait.workspace = true
autoxide-kernel.workspace = true
axum.workspace = true
sea-orm.workspace = true
utoipa.workspace = true
utoipa-axum.workspace = true
validator.workspace = true

# 1.0
[package.metadata.autoxide]
module = "bookmarks"   # `#[derive(Record)]` kiểm mọi bảng tên `bookmarks_…`

[dependencies]
autoxide-kernel.workspace = true
```

Bỏ chúng khỏi `[workspace.dependencies]` nữa. Giữ các thư viện từ vựng (`serde`, `serde_json`, `uuid`, `tokio`,
`tracing`) cùng bản lớn với core.

Thêm `.cargo/config.toml` ở gốc workspace để SQLite đóng gói được build như của Autoxide (thiếu thì SQLite biên dịch
lại câu lệnh mỗi lần chạy; `autoxide doctor` cảnh báo):

```toml
[env]
LIBSQLITE3_FLAGS = "-DSQLITE_ENABLE_QPSG"
```

## Trait `Module` (module-trait)

**Đổi gì.** `Module` nay có bốn hàm: `manifest` (bắt buộc), `configure`, `start` và `dormant`. Mọi thứ biết trước
khi module chạy nằm trong `Manifest`; mọi thứ cần service của module đăng ký trên `StartContext` trong `start`.
Service không còn được cất trong struct của module cho các getter sau.

```rust
// 0.21
impl Module for BookmarksModule {
    fn name(&self) -> &'static str { "bookmarks" }
    fn description(&self) -> &'static str { "Bookmarks: links each user keeps." }
    fn depends_on(&self) -> Vec<&'static str> { vec!["auth"] }
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> { migration::all() }
    fn permissions(&self) -> Vec<Permission> { permissions::all() }
    fn events(&self) -> Vec<EventInfo> { events::all() }
    fn translations(&self) -> Vec<(&'static str, &'static str)> {
        vec![("vi", include_str!("../locales/vi.json"))]
    }
    fn schedules(&self) -> Vec<Schedule> { vec![retention::schedule()] }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(BookmarkService::new(context.outbox()?));
        self.service = Some(service.clone());
        context.provide::<dyn api::Bookmarks>(service)
    }
    fn subscriptions(&self) -> Vec<Subscription> { /* từ self.service */ }
    fn jobs(&self) -> Vec<JobRegistration> { /* từ self.service */ }
    fn routes(&self) -> OpenApiRouter { /* từ self.service */ }
    fn tools(&self) -> Vec<Tool> { /* từ self.service */ }
}

// 1.0
impl Module for BookmarksModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("bookmarks", "Bookmarks: links each user keeps.")
            .depends_on(["auth"])
            .migrations(migration::all) // chính hàm, không phải kết quả của nó
            .records([RecordInfo::of::<entity::Bookmark>()])
            .permissions(permissions::all())
            .events(events::all())
            .translation("vi", include_str!("../locales/vi.json"))
            .schedules([retention::schedule()])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(BookmarkService::new(context.kernel()?));
        context.subscribe(Subscription::new(USER_DELETED, service.clone()))?;
        context.job(JobRegistration::new(retention::CLEANUP, Arc::new(retention::Cleanup::new(days))))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Bookmarks>(service)
    }
}
```

**Bạn thấy:** `error[E0407]: method `name` is not a member of trait `Module``, và
`error[E0046]: not all trait items implemented, missing: `manifest``.

**Sửa.** Chuyển từng hàm cũ vào hàm cùng tên của `Manifest` (`depends_on`, `migrations`, `permissions`, `events`,
`schedules`, `tenant_settings`, `features`, `limits`, `retention`…; bản dịch bằng một `translation(ngôn_ngữ, json)`
mỗi ngôn ngữ; khái niệm thử nghiệm qua `Manifest::unstable`), và từng đăng ký vào `start` (`subscribe`, `job`,
`routes`, `tools`, `task`, `check`, `prompt`, `mcp_resource`, `client_config`, mỗi thứ một lời gọi). Dữ liệu ban
đầu, dữ liệu mẫu và bản sao sandbox thì góp vào: `context.contribute::<dyn TenantSeed>(…)`, `SampleData`,
`SandboxCopy`. Bảng đầy đủ ở [`MODULE_GUIDE.vi.md`](MODULE_GUIDE.vi.md). `cargo autoxide upgrade` liệt kê mỗi hàm cũ
là `[upgrade:module-trait]`.

Bỏ `Clone` / `Default` khỏi struct cấu hình nếu chỉ để dùng cho `self.config.clone().unwrap_or_default()`: đọc cấu
hình trong `start` (`self.config.as_ref().map_or(…)`).

## Ngữ cảnh khởi động (start-context)

**Đổi gì.** Getter lấy service của kernel và hàm đăng ký điểm mở rộng của kernel, mỗi loại thành một lời gọi
generic.

```rust
// 0.21
let outbox = context.outbox()?;
let jobs = context.jobs();
context.personal_data(Arc::new(Exporter))?;

// 1.0
let outbox: Outbox = context.kernel()?;            // hay context.kernel::<Outbox>()?
let jobs = context.kernel::<JobQueue>()?;
context.contribute::<dyn PersonalData>(Arc::new(Exporter))?;
```

**Bạn thấy:** `error[E0599]: no method named `outbox` found for mutable reference `&mut StartContext<'_>``.

**Sửa.** Công cụ viết lại các lời gọi trên tham số `StartContext`. Handle là mọi kiểu cài `KernelHandle` (`Outbox`,
`JobQueue`, `ControlPlane`, `DatabaseRegistry`, `EntitlementsHandle`, `PersonalDataExport`, `RetentionCatalog`…);
luôn ghi tên trait trong `contribute::<dyn Trait>`: thiếu nó thì kiểu cụ thể được góp, không ai đọc, và module hỏng
lúc khởi động. Đăng ký gắn với một khoá giữ lời gọi riêng (`resource_type`, `badge_source`, `block_data`,
`taggable`, `usage_counter`, `search_documents`, `search_backend`).

## HTTP (http)

**Đổi gì.** Handler, route và OpenAPI dùng lớp HTTP của kernel: `#[endpoint]` (cú pháp của `utoipa::path`, thêm
khai báo ai được gọi), `routes![…]` trả `http::Routes`, derive `Schema` / `Params`, extractor `Path`, `Query`,
`State`, `ValidJson`, và câu trả lời có kiểu (`Data`, `Created`, `NoContent`, `Accepted`, `Queued`, `WithStatus`).

```rust
// 0.21
use axum::extract::{Path, State};
use axum::http::StatusCode;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

pub(crate) fn routes(service: Arc<BookmarkService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_bookmarks, create_bookmark))
        .routes(routes!(get_bookmark, delete_bookmark))
        .with_state(service)
}

#[utoipa::path(
    delete,
    path = "/{id}",
    extensions(("x-permissions" = json!(["bookmarks.write"]))),
    operation_id = "delete_bookmark",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the bookmark.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "Missing permission `bookmarks.write`.", body = Problem),
    )
)]
async fn delete_bookmark(…, Path(id): Path<Uuid>) -> Result<StatusCode, Error> {
    …
    Ok(StatusCode::NO_CONTENT)
}

// 1.0
use autoxide_kernel::http::{NoContent, Path, Routes, Schema, State, endpoint};
use autoxide_kernel::routes;

pub(crate) fn routes(service: Arc<BookmarkService>) -> Routes {
    routes![list_bookmarks, create_bookmark, get_bookmark, delete_bookmark].with_state(service)
}

#[endpoint(
    delete,
    path = "/{id}",
    permission = "bookmarks.write",
    params(("id" = Uuid, Path, description = "Id of the bookmark.")),
    responses((status = 204, description = "Deleted."))
)]
async fn delete_bookmark(…, Path(id): Path<Uuid>) -> Result<NoContent, Error> {
    …
    Ok(NoContent)
}
```

`#[endpoint]` tự thêm `operation_id` (tên hàm), `security` bearer, `x-permissions` và các câu trả lời 401 / 403
chuẩn; dòng 401 / 403 tự viết vẫn giữ được. Nó không biên dịch nếu thiếu một trong `permission = "<module>.<việc>"`
(hay một danh sách), `signed_in` hoặc `public`.

**Bạn thấy:** `error[E0432]: unresolved import `utoipa``, `failed to resolve: use of unresolved module or unlinked
crate `axum``, và với endpoint thiếu khai báo quyền: `declare who may call this endpoint: …`.

**Sửa.** Công cụ chuyển thuộc tính, import, router và handler `NO_CONTENT`. Phần tự sửa:

- `#[utoipa::path]` không có `x-permissions` (công cụ báo): thêm `permission`, `signed_in` hoặc `public`;
- `axum::Json` ở request: `ValidJson<T>`; ở câu trả lời: `Data<T>` / `Created<T>`; thân thô: `http::Body` hay
  `http::RawBody`; chuyển hướng: `http::Redirect`; mã trạng thái khác: `response::WithStatus`;
- `OpenApiRouter::nest` / `merge`: `Routes::nest(path, routes)` / `Routes::merge(routes)`;
- `axum::http::HeaderMap` trong handler: nhận `Headers` (một extractor) và đọc `headers.get("name")`.

## Kiểm đầu vào (validation)

**Đổi gì.** Kernel có `#[derive(Validate)]` riêng (`autoxide_kernel::http::Validate`), cùng thuộc tính
`#[validate(…)]` và cùng lỗi; kernel không còn phụ thuộc `validator`, và `Error` không còn chuyển từ
`validator::ValidationErrors`.

**Bạn thấy:** `the trait bound `X: autoxide_kernel::http::Validate` is not satisfied` (kiểu derive
`validator::Validate`), hoặc `error[E0277]: `?` couldn't convert the error to `Error``.

**Sửa.** Derive `Validate` của kernel (công cụ đổi import). Hàm `validate()` viết tay trả lỗi của kernel: dựng bằng
`Error::validation` / `FieldError` như service vẫn làm.

## Database (database)

**Đổi gì.** Module khai bảng là record của lớp `db` của kernel và truy vấn qua handle của khách,
`tenant.db()` — handle tự thêm điều kiện khách vào **mọi** truy vấn và từ chối ghi dòng của khách khác. Entity
SeaORM, `.scoped(&tenant)`, `tenant.database()`, `fetch_page` và các trait kết nối của SeaORM không còn với tới được.

```rust
// 0.21 — entity.rs
#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "bookmarks_bookmark")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub owner_id: Uuid,
    pub url: String,
    pub created_at: Timestamp,
}
impl ActiveModelBehavior for ActiveModel {}
impl autoxide_kernel::tenancy::TenantScoped for Entity { … }

// 1.0
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookmarks_bookmark", scope = tenant)]
pub(crate) struct Bookmark {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub owner_id: Uuid,
    pub url: String,
    pub created_at: Timestamp,
}
```

Và khai nó trong manifest: `.records([RecordInfo::of::<entity::Bookmark>()])`.

Truy vấn, đặt cạnh nhau:

| 0.21 | 1.0 |
| --- | --- |
| `Entity::find().filter(Column::OwnerId.eq(x)).scoped(tenant).all(tenant.database().read())` | `tenant.db().read().find::<Bookmark>().filter(Bookmark::OWNER_ID.eq(x)).all().await` |
| `Entity::find_by_id(id)….one(…)` | `….find::<Bookmark>().filter(Bookmark::ID.eq(id)).one().await` |
| `….count(…)` (một `u64`) | `….count().await` (một `i64`) |
| `fetch_page(select, Column::Id, \|row\| row.id, page, read)` | `….find::<Bookmark>().filter(…).page(Bookmark::ID, page).await` |
| `let tx = tenant.database().begin_write().await?` | `let tx = tenant.db().begin_write().await?` |
| `ActiveModel { id: Set(…), … }.insert(&tx)` | `tx.insert(bookmark.clone()).exec().await` |
| `error.sql_err() == Some(SqlErr::UniqueConstraintViolation(_))` | `autoxide_kernel::db::is_unique_violation(&error)` |
| `Entity::delete_many().filter(…).scoped(tenant).exec(&tx)` (`rows_affected`) | `tx.delete::<Bookmark>().filter(…).exec().await` (số dòng) |
| `rows::lock_one`, `rows::adjust` | `Find::for_update`, `Tx::lock_key`, `Update::adjust` |
| Job của cả database: `Entity::delete_many()….exec(job.database.write())` | `let sweep = job.all_tenants("<lý do>"); let tx = sweep.begin_write().await?; …; tx.commit().await?` |
| SQL viết tay: `ConnectionTrait::query_all_raw(Statement::from_string(…))` | `let rows: Vec<(String,)> = handle.sql("SELECT …").all().await?` (chạy trên cả hai database; thử nghiệm: `use autoxide_kernel::unstable::db::SqlQueries as _;`, feature `unstable` của kernel) |

Cột `tenant_id` có kiểu `TenantKey` (`TenantKey::new(tenant.id())`). Hàm của kernel tham gia transaction của bạn
(`Outbox::record`, `Principal::require_write_at`, `JobQueue::enqueue_database`…) nhận handle, không nhận transaction
SeaORM.

**Bạn thấy:** `unresolved import `sea_orm``, `no method named `database` found for reference `&TenantContext``,
`cannot find function `fetch_page``.

**Sửa.** Làm tay, từng bảng: viết record, rồi thay từng truy vấn theo bảng trên. Luật handle áp ở
[`MODULE_GUIDE.vi.md`](MODULE_GUIDE.vi.md); API truy vấn đầy đủ là tài liệu của `autoxide_kernel::db`. Giữ các index
đã có: danh sách có lọc và sắp cần index trên (lọc, sắp, `id`).

## Migration (migrations)

**Đổi gì.** Migration chỉ còn viết theo `autoxide_kernel::migration::Migration`: `up` và `down` ghi các bước vào một
`Plan` (`create_table`, `alter_table`, `create_index`, `drop_table`, `sql`, `sql_for(backend, …)`, `data(DataStep)`),
và kernel chạy chúng trong transaction của migration trên cả hai database. `MigrationTrait`, `MigrationName` và
`SchemaManager` bị gỡ, và `migration::prelude` không còn xuất lại `sea_query`, `sea_orm` hay `async_trait`: nó chỉ có
kiểu migration của kernel (`Plan`, `Table`, `Alter`, `Index`, `ForeignKey`…) và hàm dựng cột `schema::…`, nhận tên
cột là chuỗi. Danh sách migration là `Vec<Box<dyn Migration>>`. Database đang chạy không bị ảnh hưởng: bảng lịch sử
`<module>_migrations` giữ nguyên, và migration đã phát hành giữ `name` cũ, nên viết lại theo kiểu mới không làm nó
chạy lại.

```rust
// 0.21
pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0001_create_bookmark"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("bookmarks_bookmark")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("url", 2000))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create().name("bookmarks_bookmark_owner_idx").table("bookmarks_bookmark")
                    .col("tenant_id").col("owner_id").col("id").to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("bookmarks_bookmark").to_owned()).await
    }
}

// 1.0
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_bookmark" // tên cũ: kernel ghi migration theo tên
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("bookmarks_bookmark")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("url", 2000)),
        );
        plan.create_index(
            Index::new("bookmarks_bookmark_owner_idx")
                .on("bookmarks_bookmark", ["tenant_id", "owner_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("bookmarks_bookmark");
    }
}

// migration/mod.rs
pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    let mut migrations: Vec<Box<dyn Migration>> = vec![Box::new(m0001_create_bookmark::Migration)];
    migrations.extend(helper_tables("bookmarks", &[HelperTable::Events, HelperTable::Jobs]));
    migrations
}
```

**Bạn thấy:** `cannot find trait `MigrationTrait` in this scope`, `cannot find type `SchemaManager``,
`cannot find trait `MigrationName``.

**Sửa.** Công cụ đổi kiểu danh sách (`dyn MigrationTrait` → `dyn Migration`) và liệt kê từng migration phải viết
lại. Làm tay, từng migration: giữ tên, đổi mỗi `manager.<bước>(…).await?` thành `plan.<bước>(…)` tương ứng
(`Table::create().table(t)` → `Table::new(t)`, `.col(…)` → `.column(…)`, `Index::create().name(n).table(t).col(…)` →
`Index::new(n).on(t, [...])`, index duy nhất `Index::unique(n)`, `Table::alter()` → `Alter::table(t)`), SQL viết tay
bằng `plan.sql(…)` (cả hai database) hay `plan.sql_for(backend, …)`, đổi dữ liệu thành một `DataStep` với
`plan.data(…)`. Rồi kiểm schema giống trước trên cả hai database (`autoxide_testkit::schema_snapshot`). Các bước ở
[`MODULE_GUIDE.vi.md`](MODULE_GUIDE.vi.md).

## Event (events)

**Đổi gì.** Event nói về một đơn vị tổ chức thì khai ra, để kernel kiểm payload: `EventInfo::new(…).about_unit()` —
khi đó `Outbox::record` từ chối event loại này nếu payload không nêu `org_id` (một UUID, hay `null` cho bản ghi không
thuộc đơn vị nào); `.about_tenant()` khai event của cả khách. Module có bảng mang cột `org_id` phải khai một trong
hai cho mọi event.

**Bạn thấy:** không lỗi biên dịch; lúc chạy `Outbox::record` trả lỗi nội bộ nêu tên event.

**Sửa.** Thêm `.about_unit()` hay `.about_tenant()` cho từng `EventInfo` của module có đơn vị; loại đầu thì đưa
`org_id` vào payload. Phát, thử lại và `Subscription::new(name, handler)` không đổi.

## Thời gian (time)

**Đổi gì.** Thời gian là kiểu của kernel (`autoxide_kernel::time::{Timestamp, Date, Duration, TimeOfDay,
TimeZone}`); `jiff` không nằm trong hợp đồng. `time::SignedDuration` bị gỡ (dùng `time::Duration`), và
`Date::weekday` thành `Date::day_of_week`. `StepUp::window` là một `Duration` (đọc bằng `Duration::as_secs`).

**Bạn thấy:** `cannot find type `SignedDuration` in module `autoxide_kernel::time``, `no method named `weekday``.

**Sửa.** Công cụ đổi `SignedDuration` thành `Duration`; hàm dựng giữ tên (`from_secs`, `from_mins`, `from_hours`,
`from_days`). Giá trị trong `api` của module chính thức từng là kiểu `jiff` nay là kiểu của kernel (`OpeningRange`
giữ `TimeOfDay`: `hour()`, `minute()`, `TimeOfDay::parse_hm("08:00")`).

## Hạng thử nghiệm (unstable-tier)

**Đổi gì.** Phần thử nghiệm của kernel chuyển ra sau feature Cargo `unstable` (mặc định tắt) và đường dẫn
`autoxide_kernel::unstable::…`: hợp đồng bộ nối (`einvoice`, `zns`, `voice`, `sms`, `push`, `payment`), `blocks`,
`analytics`, `report`, `automation`, `custom_fields`, `sync`, `moderation`, `store`, và các tiện ích vận hành
(`find`, `suggest`, `summary`, `work`, `usages`, `texts`, `reasons`, `tags`, `bulk`, `list_exports`, `connections`,
`resolve`); từ `tenancy`: `sandbox`, `distribution`, tên miền riêng, site, link token, dời khách và
`check_return_url`. `Manifest::unstable` và getter của các danh mục thử nghiệm trên `StartContext` cũng cần feature.

```toml
[dependencies]
autoxide-kernel = { workspace = true, features = ["unstable"] }

[dev-dependencies]
autoxide-testkit = { workspace = true, features = ["unstable"] }   # FakeSmsSender, FakePaymentGateway…
```

**Bạn thấy:** `could not find `sms` in `autoxide_kernel``.

**Sửa.** Công cụ đổi đường dẫn và bật feature của kernel; tự bật feature của testkit khi test dùng bản giả của hợp
đồng thử nghiệm. Khai feature cả khi binary của bạn cũng build `autoxide` (vốn bật nó): module dựa vào việc Cargo
gộp feature sẽ hỏng khi build một mình.

## Hạng nội bộ (host-tier)

Sao lưu, chuyển dữ liệu, khoá migration, rollback và quản lý placement rời đường dẫn công khai
(`autoxide_kernel::backup`, `transfer`, `migration::{MigrationLock, RollbackPlan…}`, `tenancy::{Placements…}`).
Module chưa bao giờ cần chúng; `cargo autoxide check` từ chối `autoxide_kernel::host` (luật `host-tier`). Test đổi
placement dùng `TestApp::set_placement_country` / `set_placement_storage`.

## Kiểu không đóng (non-exhaustive)

**Đổi gì.** Struct và enum công khai của kernel, testkit và `api` của module chính thức là `#[non_exhaustive]`, trừ
loại mà biến thể quyết định ai được làm gì hay tiền đi đâu, để thêm trường hay biến thể về sau không làm vỡ code.

**Bạn thấy:** `error[E0639]: cannot create non-exhaustive struct using struct expression`, và
`error[E0004]: non-exhaustive patterns: `_` not covered`.

**Sửa.** Dựng struct bằng hàm tạo và setter (`NewTenant::new(slug, name).placement(…)`,
`TenantChanges::new().status("suspended")`, `StepUp::new(at, window)`, `OutboundCall::new(…).record(true)`…; setter
mang tên trường), và thêm nhánh `_ =>` chọn đường an toàn cho biến thể thêm sau (bỏ qua kèm log `warn`, chuyển cho
người, từ chối).

## Testkit (testkit)

| 0.21 | 1.0 |
| --- | --- |
| `response.status()` (một `http::StatusCode`) | `response.status_code()` (`autoxide_testkit::http::StatusCode`; so được với `200`) |
| `response.headers().get("x")` | `response.header("x")`, `header_all("x")`, `has_header("x")` |
| `TestRequest::body(Body)` | `bytes(…)` / `chunks(…)`; thân không bao giờ hết: `open_stream()` |
| `TestDatabase::connect()` (kết nối SeaORM) | `Database` của kernel |
| `schema_snapshot(app.database().write())` | `schema_snapshot(app.database())` |
| SQL xuyên khách trong test: `app.database().read().query_all_raw(…)` | `autoxide_testkit::all_tenants(app.database()).read().sql("…").all().await` (cùng `SqlQueries` ở trên), hay `find::<Record>()` |
| `JobQueue::enqueue_database(app.database().write(), …)` | `let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await?; …enqueue_database(&tx, …); tx.commit()` |
| `db::executor_for_tests` | `autoxide_testkit::all_tenants(&database)` |
| `bench_seed::insert_all` (entity SeaORM) | `bench_seed::insert_records` |
| `app.router()` từng là `axum::Router` | `AppRouter` không lộ ruột (có `unstable`: `into_axum` / `from_axum`) |

`POST` đã đăng nhập nay cần `Idempotency-Key`; client test tự thêm một key mới cho mỗi `POST` (tắt bằng
`without_idempotency_key()` để test lời từ chối).

## Bộ nối (connectors)

Hợp đồng bộ nối nhận `http::Headers` của kernel thay cho header map của thư viện HTTP, và mọi callback có chữ ký phải
do bộ nối kiểm:

| 0.21 | 1.0 |
| --- | --- |
| `PaymentGateway::verify_webhook(&HeaderMap, …)`, `BankFeed::verify_webhook` | `verify_signed(tenant, &Headers, body)` (bắt buộc) |
| `IdentityVerifier::verify_callback(&HeaderMap, …)` | `verify_signed_callback(tenant, &Headers, body)` (bắt buộc, không có mặc định) |
| `VoiceProvider::verify_webhook(&HeaderMap, …)` | cùng hàm, nhận `&Headers` |
| `StorePurchases::notification(&HeaderMap, …)`, `ShippingCarrier::parse_webhook(&HeaderMap, …)` | `&Headers` |

`headers.get("x-signature")` trả `Option<&str>` (tên so không phân biệt hoa thường; giá trị không phải ASCII nhìn
thấy được coi như vắng). Trong test: `Headers::from_pairs([("x-signature", "…")])`.

## Tách / gộp khách (tenancy)

`Relocation::on_switch` bị gỡ: góp `dyn SwitchHook` trong `start`. `SwitchHook::switch` nhận
`control: &db::AllTenantsTx` (đọc ghi qua nó, không commit). `RelocateTable::copy` / `clean` bị gỡ; `copy_into` /
`clean_from` nhận `db::AllTenantsTx` và là bắt buộc.

## Cấu hình (settings)

`Setting::renamed_from`, `Setting::old_name`, `TenantSetting::formerly` và `TenantSetting::former_name` bị gỡ: cấu
hình chỉ đọc theo tên hiện tại. Nếu bạn từng đổi tên một cấu hình, báo người cài đổi tên trong cấu hình của họ.

## Hành vi (behaviour)

Thay đổi test có thể nhận ra mà không có lỗi biên dịch:

- `POST` đã đăng nhập thiếu `Idempotency-Key` trả `400 idempotency_key_required` (client test tự gửi).
- `#[validate(email)]` và `email::is_valid` dùng một luật: tên miền có dấu chấm, không nhận tên miền dạng IP, độ dài
  tính theo byte; chữ ngoài ASCII được nhận trước `@`.
- Gọi `StartContext::routes` hai lần với route trùng, hay góp `TenantSeed`, `SampleData` hoặc `SandboxCopy` hai lần,
  là lỗi khởi động nêu chỗ trùng.
- Task từ chối chạy trả mã `task_refused`.
- Người gọi chỉ có quyền đọc nhận `403 read_only_access` cho mọi thay đổi, trên REST lẫn MCP.
