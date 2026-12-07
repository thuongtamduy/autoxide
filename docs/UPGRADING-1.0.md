# Upgrading a module from 0.21 to 1.0

For people who write an Autoxide module in their own repository and built it on **0.21** (the last release
before the 1.0 contract). Between 0.21 and 1.0 the module contract was reshaped once, so that it can then stay
stable: a module now reaches the database, HTTP, OpenAPI, input checks, migrations and time **only through the
kernel's own layers**, and declares itself in one place. Nothing here changes what your module does for its
users; it changes how the code says it.

Vietnamese: [`UPGRADING-1.0.vi.md`](UPGRADING-1.0.vi.md). For later releases the general guide is
[`guides/upgrading-modules.md`](guides/upgrading-modules.md); the rules of the contract are in
[`COMPATIBILITY.md`](COMPATIBILITY.md#rust-api-for-modules).

## The short way

1. Commit your work, so `git diff` shows exactly what the upgrade changed.
2. Change the tag of the three core crates together in your workspace `Cargo.toml`
   (`autoxide`, `autoxide-kernel`, `autoxide-testkit`), and the Rust version (`rust-toolchain.toml`) to the one
   of the new release.
3. Install the `cargo autoxide` command of the **new** release and run it at the root of your repository:

   ```bash
   cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
   cargo autoxide upgrade            # --dry-run to only look
   cargo fmt --all
   ```

   It makes every change that has exactly one right answer (the [table below](#what-the-tool-changes)) and prints
   each place left to change by hand as `file:line: [upgrade:<section>] …`, with a link to the section of this
   guide that explains it.
4. `cargo check --workspace --all-targets`, and fix what is left section by section. The compiler messages you
   will see are quoted in each section.
5. Run `cargo autoxide upgrade` again until it lists nothing (a run after you rewrote the entities also removes
   `sea-orm` from `Cargo.toml`), then `cargo autoxide check` (the source rules of
   the core) and your tests on **both** SQLite and PostgreSQL (`./check.sh` of a generated repository).

The order of the sections is the order that keeps the compiler output short: dependencies, then how the module
declares itself, then HTTP, then the database.

### What the tool changes

| 0.21 | 1.0 |
| --- | --- |
| `#[async_trait::async_trait]`, `use async_trait::async_trait` | `#[autoxide_kernel::async_trait]`, `use autoxide_kernel::async_trait` |
| `utoipa::ToSchema`, `utoipa::IntoParams` (import and `#[derive]`) | `autoxide_kernel::http::Schema`, `autoxide_kernel::http::Params` |
| `validator::Validate` | `autoxide_kernel::http::Validate` |
| `axum::extract::{Path, Query, State}` | `autoxide_kernel::http::{Path, Query, State}` |
| `axum::http::HeaderMap` | `autoxide_kernel::http::Headers` (read the [connectors](#connectors) section) |
| `#[utoipa::path(…, extensions(("x-permissions" = json!(["a.b"]))), operation_id = "f", security(("bearer" = [])), …)]` | `#[endpoint(…, permission = "a.b", …)]` (`json!([])` → `signed_in`, `x-public` → `public`, `x-approval` → `approval = "agent"`) |
| `OpenApiRouter::new().routes(routes!(a, b)).routes(routes!(c))` | `routes![a, b, c]` |
| `.routes(routes!(x))` on a router | `.merge(routes![x])` |
| `-> Result<StatusCode, Error>` returning only `StatusCode::NO_CONTENT` | `-> Result<NoContent, Error>`, `Ok(NoContent)` |
| `context.outbox()?`, `context.jobs()`, `context.entitlements()`… | `context.kernel::<Outbox>()?`, `context.kernel::<JobQueue>()?`… |
| `context.personal_data(x)?`, `context.work_source(x)?`… | `context.contribute::<dyn PersonalData>(x)?`… |
| `autoxide_kernel::{sms, payment, blocks, sync, …}` and the advanced parts of `tenancy` | `autoxide_kernel::unstable::…`, and the `unstable` feature in `Cargo.toml` ([unstable tier](#unstable-tier)) |
| `autoxide_kernel::sms::PhoneNumber` | `autoxide_kernel::unstable::phone::PhoneNumber` |
| `autoxide_kernel::bench_seed` | `autoxide_testkit::bench_seed` |
| `jiff::SignedDuration`, `autoxide_kernel::time::SignedDuration` | `autoxide_kernel::time::Duration` |
| In tests: `axum::http::StatusCode`, `response.status()` | `autoxide_testkit::http::StatusCode`, `response.status_code()` |
| In tests: `schema_snapshot(database.write())` | `schema_snapshot(database)` |
| `Cargo.toml`: `async-trait`, `axum`, `sea-orm`, `sea-query`, `utoipa`, `utoipa-axum`, `validator`, `jiff` | removed once no code of the crate names them |
| `Cargo.toml` of a module crate | `[package.metadata.autoxide] module = "<name>"` added |
| No `.cargo/config.toml` | created with the SQLite build flag |

Everything else is in the sections below. The tool reads text, not types: after it runs, the compiler is the
judge. Imports it adds are one `use` per path; group them by hand if you like (`cargo fmt` does not). If it changed
something wrongly, `git diff` shows it and `git checkout -- <file>` undoes it — and please
open an issue with the snippet.

## Dependencies

**What changed.** The kernel wraps the libraries under it (`sea-orm`, `sea-query`, `sqlx`, `axum`, `http`,
`tower`, `utoipa`, `validator`, `jiff`, `async-trait`); a module no longer names them, so the core can move them
to a new major version without breaking you. `cargo autoxide check` refuses a module that still depends on one
(rule `wrapped-libraries`).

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
module = "bookmarks"   # `#[derive(Record)]` checks that every table is named `bookmarks_…`

[dependencies]
autoxide-kernel.workspace = true
```

Remove them from `[workspace.dependencies]` too. Keep the vocabulary libraries (`serde`, `serde_json`, `uuid`,
`tokio`, `tracing`) at the major version of the core.

Add `.cargo/config.toml` at the root of the workspace, so the bundled SQLite is built like Autoxide's own
(without it SQLite re-compiles statements on every run; `autoxide doctor` warns):

```toml
[env]
LIBSQLITE3_FLAGS = "-DSQLITE_ENABLE_QPSG"
```

## Module trait

**What changed.** `Module` now has four functions: `manifest` (required), `configure`, `start` and `dormant`.
Everything known before the module starts goes into the `Manifest`; everything that needs the module's service
is registered on `StartContext` in `start`. The service is no longer kept in the module struct for later
getters.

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
    fn subscriptions(&self) -> Vec<Subscription> { /* from self.service */ }
    fn jobs(&self) -> Vec<JobRegistration> { /* from self.service */ }
    fn routes(&self) -> OpenApiRouter { /* from self.service */ }
    fn tools(&self) -> Vec<Tool> { /* from self.service */ }
}

// 1.0
impl Module for BookmarksModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("bookmarks", "Bookmarks: links each user keeps.")
            .depends_on(["auth"])
            .migrations(migration::all) // the function, not its result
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

**What you see:** `error[E0407]: method `name` is not a member of trait `Module``, and
`error[E0046]: not all trait items implemented, missing: `manifest``.

**Fix.** Move each old function into the `Manifest` function of the same name (`depends_on`, `migrations`,
`permissions`, `events`, `schedules`, `tenant_settings`, `features`, `limits`, `retention`…; translations with one
`translation(lang, json)` per language; the experimental concepts through `Manifest::unstable`), and each
registration into `start` (`subscribe`, `job`, `routes`, `tools`, `task`, `check`, `prompt`, `mcp_resource`,
`client_config`, one call each). Initial data, sample data and sandbox copies are contributed:
`context.contribute::<dyn TenantSeed>(…)`, `SampleData`, `SandboxCopy`. The full table is in
[`MODULE_GUIDE.md`](MODULE_GUIDE.md#declaring-a-module). `cargo autoxide upgrade` lists every old function as
`[upgrade:module-trait]`.

Drop `Clone`/`Default` from your config struct if they were only there for `self.config.clone().unwrap_or_default()`:
read the config in `start` (`self.config.as_ref().map_or(…)`).

## Start context

**What changed.** The getters of kernel services and the registrations of kernel extension points each became
one generic call.

```rust
// 0.21
let outbox = context.outbox()?;
let jobs = context.jobs();
context.personal_data(Arc::new(Exporter))?;

// 1.0
let outbox: Outbox = context.kernel()?;            // or context.kernel::<Outbox>()?
let jobs = context.kernel::<JobQueue>()?;
context.contribute::<dyn PersonalData>(Arc::new(Exporter))?;
```

**What you see:** `error[E0599]: no method named `outbox` found for mutable reference `&mut StartContext<'_>``.

**Fix.** The tool rewrites the calls on the `StartContext` parameter. The handles are every type that implements
`KernelHandle` (`Outbox`, `JobQueue`, `ControlPlane`, `DatabaseRegistry`, `EntitlementsHandle`,
`PersonalDataExport`, `RetentionCatalog`…); always name the trait in `contribute::<dyn Trait>`: without it the
concrete type is contributed, nobody reads it, and the module fails at start. Registrations that bind a key keep
their own call (`resource_type`, `badge_source`, `block_data`, `taggable`, `usage_counter`, `search_documents`,
`search_backend`).

## HTTP

**What changed.** Handlers, routes and OpenAPI use the kernel's HTTP layer: `#[endpoint]` (the grammar of
`utoipa::path`, plus who may call), `routes![…]` returning `http::Routes`, the derive `Schema` / `Params`, the
extractors `Path`, `Query`, `State`, `ValidJson`, and typed answers (`Data`, `Created`, `NoContent`, `Accepted`,
`Queued`, `WithStatus`).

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

`#[endpoint]` adds `operation_id` (the function name), the bearer `security`, `x-permissions` and the standard
401 / 403 answers; you may keep your own 401 / 403 lines. It refuses to compile without one of
`permission = "<module>.<action>"` (or a list), `signed_in` or `public`.

**What you see:** `error[E0432]: unresolved import `utoipa``, `failed to resolve: use of unresolved module or
unlinked crate `axum``, and for an endpoint without access: `declare who may call this endpoint: …`.

**Fix.** The tool converts the attributes, imports, routers and `NO_CONTENT` handlers. By hand:

- an `#[utoipa::path]` without `x-permissions` (the tool says so): add `permission`, `signed_in` or `public`;
- `axum::Json` in a request: `ValidJson<T>`; in an answer: `Data<T>` / `Created<T>`; a raw body: `http::Body` or
  `http::RawBody`; a redirect: `http::Redirect`; another status: `response::WithStatus`;
- `OpenApiRouter::nest` / `merge`: `Routes::nest(path, routes)` / `Routes::merge(routes)`;
- `axum::http::HeaderMap` in a handler: take `Headers` (an extractor) and read `headers.get("name")`.

## Validation

**What changed.** The kernel has its own `#[derive(Validate)]` (`autoxide_kernel::http::Validate`), with the same
`#[validate(…)]` attributes and the same errors; the kernel no longer depends on `validator`, and `Error` no
longer converts from `validator::ValidationErrors`.

**What you see:** `the trait bound `X: autoxide_kernel::http::Validate` is not satisfied` (a type that derives
`validator::Validate`), or `error[E0277]: `?` couldn't convert the error to `Error``.

**Fix.** Derive the kernel's `Validate` (the tool rewrites the import). A hand-written `validate()` returns
the kernel's errors: build them with `Error::validation` / `FieldError` as the service does.

## Database

**What changed.** A module declares its tables as records of the kernel's `db` layer and queries through the
handle of its tenant, `tenant.db()`, which adds the tenant filter to **every** query and refuses to write a row
of another tenant. SeaORM entities, `.scoped(&tenant)`, `tenant.database()`, `fetch_page` and the SeaORM
connection traits are no longer reachable.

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

And declare it in the manifest: `.records([RecordInfo::of::<entity::Bookmark>()])`.

Queries, side by side:

| 0.21 | 1.0 |
| --- | --- |
| `Entity::find().filter(Column::OwnerId.eq(x)).scoped(tenant).all(tenant.database().read())` | `tenant.db().read().find::<Bookmark>().filter(Bookmark::OWNER_ID.eq(x)).all().await` |
| `Entity::find_by_id(id)….one(…)` | `….find::<Bookmark>().filter(Bookmark::ID.eq(id)).one().await` |
| `….count(…)` (a `u64`) | `….count().await` (an `i64`) |
| `fetch_page(select, Column::Id, \|row\| row.id, page, read)` | `….find::<Bookmark>().filter(…).page(Bookmark::ID, page).await` |
| `let tx = tenant.database().begin_write().await?` | `let tx = tenant.db().begin_write().await?` |
| `ActiveModel { id: Set(…), … }.insert(&tx)` | `tx.insert(bookmark.clone()).exec().await` |
| `error.sql_err() == Some(SqlErr::UniqueConstraintViolation(_))` | `autoxide_kernel::db::is_unique_violation(&error)` |
| `Entity::delete_many().filter(…).scoped(tenant).exec(&tx)` (`rows_affected`) | `tx.delete::<Bookmark>().filter(…).exec().await` (the count) |
| `rows::lock_one`, `rows::adjust` | `Find::for_update`, `Tx::lock_key`, `Update::adjust` |
| A database-wide job: `Entity::delete_many()….exec(job.database.write())` | `let sweep = job.all_tenants("<why>"); let tx = sweep.begin_write().await?; …; tx.commit().await?` |
| Hand-written SQL: `ConnectionTrait::query_all_raw(Statement::from_string(…))` | `let rows: Vec<(String,)> = handle.sql("SELECT …").all().await?` (on both databases; experimental: `use autoxide_kernel::unstable::db::SqlQueries as _;`, kernel feature `unstable`) |

The `tenant_id` column is a `TenantKey` (`TenantKey::new(tenant.id())`). Kernel functions that join your
transaction (`Outbox::record`, `Principal::require_write_at`, `JobQueue::enqueue_database`…) take the handle,
not a SeaORM transaction.

**What you see:** `unresolved import `sea_orm``, `no method named `database` found for reference
`&TenantContext``, `cannot find function `fetch_page``.

**Fix.** By hand, one table at a time: write the record, then replace each query with the table above. The rules
the handle enforces are in [`MODULE_GUIDE.md`](MODULE_GUIDE.md#tenants-classify-every-table-filter-every-query);
the full query API is the documentation of `autoxide_kernel::db`. Keep the indexes you had: a filtered and sorted
list needs an index on (filter, sort, `id`).

## Migrations

**What changed.** Migrations are written only as `autoxide_kernel::migration::Migration`: `up` and `down` record
steps in a `Plan` (`create_table`, `alter_table`, `create_index`, `drop_table`, `sql`, `sql_for(backend, …)`,
`data(DataStep)`), and the kernel runs them in the migration's transaction on both databases. `MigrationTrait`,
`MigrationName` and `SchemaManager` are gone, and `migration::prelude` no longer re-exports `sea_query`, `sea_orm` or
`async_trait`: it holds the kernel's migration types (`Plan`, `Table`, `Alter`, `Index`, `ForeignKey`…) and the
column builders `schema::…`, which take the column name as a string. A migration list is a
`Vec<Box<dyn Migration>>`. Your database keeps working: the history table `<module>_migrations` is unchanged, and
a released migration keeps its `name`, so rewriting it in the new style does not run it again.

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
        "m0001_create_bookmark" // the name it had: the kernel records migrations by name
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

**What you see:** `cannot find trait `MigrationTrait` in this scope`, `cannot find type `SchemaManager``,
`cannot find trait `MigrationName``.

**Fix.** The tool changes the list type (`dyn MigrationTrait` → `dyn Migration`) and lists every migration to
rewrite. By hand, per migration: keep the name, turn each `manager.<step>(…).await?` into the matching `plan.<step>(…)`
(`Table::create().table(t)` → `Table::new(t)`, `.col(…)` → `.column(…)`, `Index::create().name(n).table(t).col(…)` →
`Index::new(n).on(t, [...])`, a unique index `Index::unique(n)`, `Table::alter()` → `Alter::table(t)`), hand-written
SQL with `plan.sql(…)` (both databases) or `plan.sql_for(backend, …)`, and a data change as a `DataStep` with
`plan.data(…)`. Then check the schema is the same as before on both databases (`autoxide_testkit::schema_snapshot`).
The steps are in [`MODULE_GUIDE.md`](MODULE_GUIDE.md#2-tables-migrations-and-entities).

## Events

**What changed.** An event that is about one organization unit declares it, so the kernel can check the payload:
`EventInfo::new(…).about_unit()` — `Outbox::record` then refuses such an event whose payload states no `org_id`
(a UUID, or `null` for a record of no unit); `.about_tenant()` declares a tenant-wide event. A module whose
tables have an `org_id` column must declare one of the two on every event.

**What you see:** no compile error; at run time `Outbox::record` answers an internal error naming the event.

**Fix.** Add `.about_unit()` or `.about_tenant()` to each `EventInfo` of a module with units; put `org_id` in the
payload of the first kind. Delivery, retries and `Subscription::new(name, handler)` are unchanged.

## Time

**What changed.** Time is the kernel's own (`autoxide_kernel::time::{Timestamp, Date, Duration, TimeOfDay,
TimeZone}`); `jiff` is not in the contract. `time::SignedDuration` is gone (use `time::Duration`), and
`Date::weekday` is `Date::day_of_week`. `StepUp::window` is a `Duration` (`Duration::as_secs` to read it).

**What you see:** `cannot find type `SignedDuration` in module `autoxide_kernel::time``, `no method named
`weekday``.

**Fix.** The tool renames `SignedDuration` to `Duration`; its constructors are the same (`from_secs`,
`from_mins`, `from_hours`, `from_days`). A value of an official module's `api` that was a `jiff` type is now the
kernel's (`OpeningRange` holds `TimeOfDay`: `hour()`, `minute()`, `TimeOfDay::parse_hm("08:00")`).

## Unstable tier

**What changed.** The experimental part of the kernel moved behind the Cargo feature `unstable` (off by default)
and the path `autoxide_kernel::unstable::…`: the connector contracts (`einvoice`, `zns`, `voice`, `sms`, `push`,
`payment`), `blocks`, `analytics`, `report`, `automation`, `custom_fields`, `sync`, `moderation`, `store`, and the
operations helpers (`find`, `suggest`, `summary`, `work`, `usages`, `texts`, `reasons`, `tags`, `bulk`,
`list_exports`, `connections`, `resolve`); from `tenancy`: `sandbox`, `distribution`, custom domains, sites, link
tokens, tenant moves and `check_return_url`. `Manifest::unstable` and the `StartContext` getters of experimental
registries need the feature too.

```toml
[dependencies]
autoxide-kernel = { workspace = true, features = ["unstable"] }

[dev-dependencies]
autoxide-testkit = { workspace = true, features = ["unstable"] }   # FakeSmsSender, FakePaymentGateway…
```

**What you see:** `could not find `sms` in `autoxide_kernel``.

**Fix.** The tool rewrites the paths and turns the kernel feature on; turn on the testkit feature yourself when
your tests use the fakes of experimental contracts. Declare the feature even when your binary also builds
`autoxide` (which turns it on): a module that relies on Cargo's feature unification stops compiling when built
alone.

## Host tier

Backup, data transfer, the migration lock, rollback and placement management left the public paths
(`autoxide_kernel::backup`, `transfer`, `migration::{MigrationLock, RollbackPlan…}`, `tenancy::{Placements…}`). A
module never needed them; `cargo autoxide check` refuses `autoxide_kernel::host` (rule `host-tier`). A test that
changes a placement uses `TestApp::set_placement_country` / `set_placement_storage`.

## Non-exhaustive

**What changed.** Public structs and enums of the kernel, the test kit and the `api` of official modules are
`#[non_exhaustive]` unless their variants decide who may do what or where money goes, so adding a field or a
variant later is not a break.

**What you see:** `error[E0639]: cannot create non-exhaustive struct using struct expression`, and
`error[E0004]: non-exhaustive patterns: `_` not covered`.

**Fix.** Build the struct with its constructor and setters (`NewTenant::new(slug, name).placement(…)`,
`TenantChanges::new().status("suspended")`, `StepUp::new(at, window)`, `OutboundCall::new(…).record(true)`…; a setter
has the name of the field), and add a `_ =>` arm that takes the safe choice for a variant added later (skip with a
`warn` log, hand over to a person, refuse).

## Testkit

| 0.21 | 1.0 |
| --- | --- |
| `response.status()` (an `http::StatusCode`) | `response.status_code()` (`autoxide_testkit::http::StatusCode`; compares with `200` too) |
| `response.headers().get("x")` | `response.header("x")`, `header_all("x")`, `has_header("x")` |
| `TestRequest::body(Body)` | `bytes(…)` / `chunks(…)`; a body that never ends: `open_stream()` |
| `TestDatabase::connect()` (a SeaORM connection) | the kernel's `Database` |
| `schema_snapshot(app.database().write())` | `schema_snapshot(app.database())` |
| SQL across tenants in a test: `app.database().read().query_all_raw(…)` | `autoxide_testkit::all_tenants(app.database()).read().sql("…").all().await` (with `SqlQueries`, above), or `find::<Record>()` |
| `JobQueue::enqueue_database(app.database().write(), …)` | `let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await?; …enqueue_database(&tx, …); tx.commit()` |
| `db::executor_for_tests` | `autoxide_testkit::all_tenants(&database)` |
| `bench_seed::insert_all` (SeaORM entities) | `bench_seed::insert_records` |
| `app.router()` was an `axum::Router` | an opaque `AppRouter` (with `unstable`: `into_axum` / `from_axum`) |

A signed-in `POST` now needs an `Idempotency-Key`; the test client adds a fresh one to every `POST` (turn it off
with `without_idempotency_key()` to test the refusal).

## Connectors

Connector contracts take the kernel's `http::Headers` instead of the HTTP library's header map, and every signed
callback must be checked by the connector:

| 0.21 | 1.0 |
| --- | --- |
| `PaymentGateway::verify_webhook(&HeaderMap, …)`, `BankFeed::verify_webhook` | `verify_signed(tenant, &Headers, body)` (required) |
| `IdentityVerifier::verify_callback(&HeaderMap, …)` | `verify_signed_callback(tenant, &Headers, body)` (required, no default) |
| `VoiceProvider::verify_webhook(&HeaderMap, …)` | the same method with `&Headers` |
| `StorePurchases::notification(&HeaderMap, …)`, `ShippingCarrier::parse_webhook(&HeaderMap, …)` | `&Headers` |

`headers.get("x-signature")` returns `Option<&str>` (names compared case-insensitively; a value that is not
visible ASCII reads as absent). In a test: `Headers::from_pairs([("x-signature", "…")])`.

## Tenancy

`Relocation::on_switch` is gone: contribute `dyn SwitchHook` in `start`. `SwitchHook::switch` receives
`control: &db::AllTenantsTx` (read and write through it, do not commit it). `RelocateTable::copy` / `clean` are
gone; `copy_into` / `clean_from` take `db::AllTenantsTx` and are required.

## Settings

`Setting::renamed_from`, `Setting::old_name`, `TenantSetting::formerly` and `TenantSetting::former_name` are gone: a
setting is read only under its current name. If you renamed one before, tell your installers to rename it in
their configuration.

## Behaviour

Changes your tests may notice without a compile error:

- A signed-in `POST` without `Idempotency-Key` answers `400 idempotency_key_required` (the test client sends one).
- `#[validate(email)]` and `email::is_valid` use one rule: a dot in the domain, no IP-literal domains, lengths in
  bytes; letters outside ASCII are accepted before `@`.
- Calling `StartContext::routes` twice with colliding routes, or contributing `TenantSeed`, `SampleData` or
  `SandboxCopy` twice, is a start-up error naming the collision.
- A task that refuses to run returns the code `task_refused`.
- A read-only caller gets `403 read_only_access` for every change, on REST and MCP alike.
