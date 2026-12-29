# Writing a module

Business features live in modules, not in the core. A module is one crate that owns its tables, declares itself to
the core through the `Module` trait, and is registered in one place. It gets everything a built-in module gets:
settings, migrations, permissions, events, jobs, REST routes in the OpenAPI document, MCP tools, translations.

Read in this order: [Getting started](GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new) (generate and run a
module) → this guide (every part of the contract) → [module recipes](guides/module-recipes.md) (one change at a time).
The Rust API of the core (kernel, test kit) is browsable as rustdoc: [`autoxide_kernel`](https://thuongtamduy.com/autoxide/latest/api/autoxide_kernel/).
Working examples, built and tested by CI on both databases:

| Example | Shows |
| --- | --- |
| [`examples/external-module`](../examples/external-module) | a module (`bookmarks/`) and its server (`server/`) in a repository of their own — what `cargo autoxide new` generates |
| [`examples/external-module/hello`](../examples/external-module/hello/src/lib.rs) | the smallest module: one public endpoint, no table |
| [`modules/notes`](../modules/notes) | a tenant-scoped, shareable record end to end (tenants, units, sync, trash, plans, import, a setting); the [parts it leaves out](#what-notes-leaves-out) point to other examples |

## Start

| Where the module lives | Generate | Register |
| --- | --- | --- |
| Your own repository (the usual case) | `cargo autoxide new <module>` ([install](GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new)) | `.module(…)` in your server ([below](#a-module-in-its-own-repository)) |
| This repository (foundation modules only; the list is closed) | `cargo xtask new-module <module> <entity>` (copy of `notes`) or `cargo xtask new-module --minimal <module>` (copy of `hello`) | [three lines](#a-module-in-this-repository) |

Both generators rename every `notes` / `note` (crate, tables, permissions, events, error codes, types, files); the
result passes the checks as it is. Then rewrite the tables, the service, the descriptions and `locales/vi.json`.

## Rules the checks enforce

`cargo xtask check` (this repository) and `cargo autoxide check` (any repository) print a `how to fix:` line under
each finding. What lives in the database is checked by the test kit (`schema_ownership_violations`,
`schema_tenancy_violations`, `relocation_violations`, `leak_check`): keep those tests.

- **Two public items.** `pub mod api;` (traits and types for other modules) and `pub fn module()`. Other modules use
  only `autoxide_<name>::api::…`; `api` does not reach into the crate.
- **Own tables only.** Every table of module `x` is `x_…` (`x_migrations` too). Never read, write or join another
  module's tables; no foreign key to them — keep the id.
- **Both databases.** Everything runs on SQLite and PostgreSQL; tests run on both.
- **Logic in the service.** Handlers and MCP tools take input, check the permission, call one service method, return
  the result; they never touch the database.
- **Errors** have a stable `code` with the module prefix (`notes.title_taken`), an English text where the error is
  made, and a Vietnamese text in `locales/vi.json`.
- **Settings** are declared with `Setting` and read through `ConfigReader`, never `std::env::var`.
- **No `unwrap`, `expect`, `panic!` outside tests; no `unsafe`.**
- **Libraries under the kernel** (`sea-orm`, `sqlx`, `axum`, `utoipa`, `validator`…) are not declared by a module
  ([below](#stability-of-the-module-contract)).

## Declaring a module

The `Module` trait has four functions; each concept has exactly one place.

```rust
impl Module for NotesModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "Sample module: personal notes.")
            .migrations(migration::all)
            .records([RecordInfo::of::<entity::Note>()])
            .permissions(permissions::all())
            .events(events::all())
            .translation("vi", include_str!("../locales/vi.json"))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(NoteService::new(context.kernel()?));
        context.subscribe(Subscription::new(USER_DELETED, service.clone()))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Notes>(service)
    }
}
```

| Function | Holds |
| --- | --- |
| `manifest` | Plain data known before start, read without starting anything (migrations, `.env.example`, module selection, docs). One `Manifest` builder function per concept: `stability`, `essential`, `always_enabled`, `depends_on`, `migrations`, `upgrades`, `records`, `tenant_settings`, `org_settings`, `retained_tables`, `secret_columns`, `unexported_tables`, `retention`, `control_plane_tables`, `cross_tenant`, `features`, `limits`, `flags`, `importers`, `exporters`, `permissions`, `events`, `resource_events`, `schedules`, `deprecations`, `cors_request_headers`, `cors_response_headers`, `graphql`, `translation`, `error_docs`, `navigation`, `relocation`; experimental ones under `unstable(…)` (`sync_resources`) |
| `configure` | Reads the module's settings (`ConfigReader`) |
| `start` | Builds the services and registers on `StartContext` what needs them: `subscribe`, `routes`, `tools`, `job`, `task`, `check`, `prompt`, `mcp_resource`, `client_config`, `usage_counter`, `resource_type`, `badge_source`, `shareable`, `import_handler`, `export_handler`; `provide` / `require` traits between modules |
| `dormant` | Personal-data duties of a module that is compiled in but turned off ([below](#personal-data)) |

- **Kernel handles**: `context.kernel::<H>()` — `Outbox`, `JobQueue`, `SyncLog`, `EntitlementsHandle`, `Trash`,
  `ControlPlane`, `DatabaseRegistry`, `unstable::privacy::PersonalDataExport`… (types that implement `KernelHandle`).
- **Kernel extension points**: `context.contribute::<dyn Trait>(Arc::new(…))?` for `TenantSeed`, `SandboxCopy`,
  `SwitchHook`, `RelocationCheck`, `PersonalData`, `SubjectData`, `DataProcessors`, `SettingGuard`, `WorkSource`,
  `FinderSource`, `FigureSource`, `ConnectionProbe`, `MailRecheck`, `ContentSource` ([content scanning](guides/content-scanning.md)). Always name the trait: without `::<dyn Trait>` the concrete type is contributed, nobody reads it, and start fails.
- The contract grows only by new `Manifest` and `StartContext` functions; a module written for an older release keeps
  compiling.

**File layout** (as in `notes`): `lib.rs` (the `Module`), `api.rs`, `config.rs`, `permissions.rs`, `events.rs`,
`entity.rs`, `migration/`, `service.rs`, `http.rs`, `tools.rs`, `tests.rs`, `locales/vi.json`. Past about 5,000
lines, group the service by feature (`session/`, `user/` in `auth`) and keep the role files at the top; tests past
about 1,000 lines go in a `tests/` folder, one file per feature.

### What `notes` leaves out

`notes` is the template `cargo xtask new-module` copies, so it shows only what a module of personal notes needs. Two
parts of the contract have no example in it; read them here.

- **`context.require::<T>()`** (a kernel type, or a trait another module `provide`s): `modules/audit/src/lib.rs`
  (`DataKeys`), `modules/auth/src/lib.rs` (`require::<dyn Mailer>`, a trait of another module).
- **GraphQL relations** (`Manifest::graphql`): every operation is in the GraphQL schema without declaring anything;
  a relation follows an id to another operation's records, so it needs a second module. The example is the doc of
  `Relation` in `crates/kernel/src/graphql/relation.rs`.

## Tables

- Each migration is a file in `src/migration/` and a line at the end of `all()`. It implements
  `autoxide_kernel::migration::Migration`: `up` and `down` record steps in a `Plan` (schema builder, no SQL; a data
  step is a `DataStep`, [below](#data-steps)). Every migration has a `down`. A released migration is never edited: add
  a new one.
- Ids are UUIDv7 made in the application (`Uuid::now_v7()`). Times are UTC. Money: [below](#money).
- An index for every list and lookup; a unique index for every uniqueness rule — the database, not a prior `SELECT`,
  settles concurrent writes.
- Event, job, rate-limit and form-token tables come from the kernel, in their current shape:
  `helper_tables(plan, "<module>", &[HelperTable::Events, HelperTable::Jobs])` in `up`, `drop_helper_tables` with the
  same list in `down` (also `HelperTable::Throttle`, `HelperTable::AntispamNonces`: [Public forms](#public-forms)). Ask
  only for what the module uses; one needed after a release is a new migration.
- Records: `#[derive(Record)]` (`modules/notes/src/entity.rs`), listed in `Manifest::records`, queried through
  `autoxide_kernel::db`: `tenant.db().read()` for reads, `read_latest()` for data that leads to a write,
  `tenant.db().begin_write()` for writes that go together. Keep write transactions short: no network calls, no
  password hashing inside. Kernel functions that join a transaction (`Outbox::record`, `Principal::require_at`,
  `OrgTree`…) take a `db` handle.
- Reports aggregate without SQL: `find::<R>().select((R::KEY, sum(R::AMOUNT))).group_by(R::KEY)`, then `having`,
  `order_by_agg_desc` + `limit`, `count_groups()`, or `page_ranked(…)` for a client list ranked by a total.
- **Soft delete**: `#[record(…, soft_delete)]` — [trash guide](guides/trash.md).

### Tenants

One installation serves many customers (tenants) whose data never mixes, in the shared database or one of their own;
module code is the same either way. Classify every table:

| Kind | `tenant_id` | Examples |
| --- | --- | --- |
| Tenant-level (almost all) | UUID, `NOT NULL`, no default | `notes_note`, `<m>_events`, `<m>_jobs` |
| Migration history | no | `<m>_migrations` |
| Control plane (describes the platform) | no — list in `Manifest::control_plane_tables` | `kernel_tenants` |

- Every unique key and index of a tenant-level table starts with `tenant_id` (`(tenant_id, email)`). Exceptions: keys
  of UUIDs only, and indexes that sweep the whole database (expiry, queues, retention), named `…_sweep_idx`.
- A list ordered by id needs `(tenant_id, id)`:
  `plan.create_index(Index::new("<table>_tenant_list_idx").on("<table>", ["tenant_id", "id"]))`.
- The record declares `#[record(table = "…", scope = tenant)]` with `tenant_id: TenantKey`. The service takes the
  customer's `TenantContext` (handlers get it as an extractor next to `Principal`; events in `event.tenant`; jobs in
  `JobContext::tenant`) and queries through `tenant.db()`, which filters every tenant record — the module never names
  `tenant_id` in a filter, and an insert for another tenant is refused. `api` trait methods take `&TenantContext`.
- Enqueue jobs with `JobQueue::enqueue(…, tenant, …)` in the change's transaction; recurring work of each tenant is a
  schedule [`for_each_tenant`](#schedules); a sweep of every tenant in one job uses
  `enqueue_database` and `job.sweep_all_tenants(&REASON)?`, `REASON` a `CrossTenant` declared in
  `Manifest::cross_tenant`.
- Anything else that crosses tenants goes through `TenantDirectory` (unstable tier) with a reason declared in
  `Manifest::cross_tenant`:

  ```rust
  const EXPIRE: CrossTenant = CrossTenant::new("notes.expire", "Expire old notes of every tenant.");
  let tenant = directory.open_other_tenant(tenant_id, &EXPIRE).await?;
  ```

  In this repository a new reason also goes in `xtask/cross-tenant-baseline.txt` and needs an independent review.
  These rules stop mistakes; they do not sandbox a module ([compatibility](COMPATIBILITY.md#tenant-isolation-in-the-rust-api)).
- **New tenant**: data it needs before its first request comes from a `TenantSeed` (contributed); it must be safe to
  run again (`autoxide tenant provision` repeats a stopped creation).
- **Erased tenant**: every row of every tenant-level table and its files are deleted, except tables in
  `Manifest::retained_tables` (records the law requires to keep).
- **Settings per tenant**: `Manifest::tenant_settings` (`<module>.<key>`), read with
  `context.require::<dyn TenantSettings>()`; partner accounts go in `CONNECTION_GROUP`, stored encrypted
  ([provider adapters](guides/provider-adapters.md)).
- **Webhooks a tenant's provider sends you**: declare an `inbound::InboundWebhook` with `context.inbound_webhook(webhook,
  receiver)`; write no route. The kernel gives every tenant its address, limits size and rate, and stores each notification
  once, through splits and merges ([how](guides/provider-adapters.md#4-receive-webhooks)).
- **Check a new setting value against the tenant's data** ("the default section must exist"): contribute a
  `tenancy::SettingGuard` for settings your module declares, per tenant or per unit. It runs on every save and removal
  (REST, GraphQL, MCP, platform staff), sees the value about to be stored and the tenant's other settings, and its
  error (422 / 409, your code) reaches the caller; nothing is stored.

  ```rust
  #[autoxide_kernel::async_trait]
  impl SettingGuard for SectionExists {
      fn settings(&self) -> Vec<&'static str> {
          vec![DEFAULT_SECTION.name()]
      }

      async fn check(&self, transaction: &TenantTx, _: &TenantContext, proposed: &ProposedSetting<'_>) -> Result<(), Error> {
          match proposed.text() {
              Some(slug) if !section_exists(transaction, slug).await? => Err(unknown_section()),
              _ => Ok(()), // `None`: the setting is being removed
          }
      }
  }
  // in `start`
  context.contribute::<dyn SettingGuard>(Arc::new(SectionExists))?;
  ```

  It runs inside the write transaction: read only, no network call; the guards of one save get 2 seconds together
  (then 503 `kernel.setting_check_timeout`). It cannot see a change made at the same moment or later: also refuse to
  delete the section a setting names, or ignore a value that no longer fits when you read it. Values copied into a
  sandbox, or changed because a unit moved, are not checked.
- **React to a changed setting**: subscribe to `kernel.setting_changed` and read the payload as
  `tenancy::SettingChanged` (`name`, `before`, `after`). A secret setting has `secret: true` and never a value. A
  webhook receives the event only when its creator holds `kernel.settings.manage`.
- **Files and keys**: `TenantStorage` (its own prefix), `SecretKey::derive_for(tenant, purpose)`.
- **Leak test** (required): write in tenant A, read every `GET` and read-only MCP tool as tenant B:

  ```rust
  let app = TestApp::builder(test)
      .tenant("a")
      .tenant_dedicated("b")            // a tenant on a database of its own
      .user_in("a", "admin-a", 1, &all)
      .user_in("b", "admin-b", 2, &all)
      .module(crate::module())
      .build()
      .await
      .unwrap();
  // … create data as "admin-a" with `marker` in its text …
  let leaks = autoxide_testkit::leak_check(&app, "admin-b", marker, &[("id", id)]).await.unwrap();
  assert_eq!(leaks, Vec::<String>::new());
  ```

  `cursor_leak_check` does the same with pagination cursors (`modules/notes/src/tenancy_tests.rs`).

### Organization units

Inside a tenant, people work in units of a tree (head office → regions → stores); the root has the tenant's id. Data
of one unit carries `org_id`; permissions reach it with a scope: `own`, `unit`, `subtree` or `tenant`.
`modules/notes` is the full example (`branch_tests.rs`).

- **Column**: `org_id` with an index `(tenant_id, org_id, id)`; existing rows: `UPDATE … SET org_id = tenant_id`.
- **Permission**: scoped — only a scoped permission can be given for less than the whole tenant. Declare it as
  `ScopedPermission::new("shop.read", "…")` (listed with `.permission()`): it has no `require`, so "holds it
  somewhere" does not compile; a handler may refuse early with `principal.may_attempt(&SHOP_WRITE)?`, and the
  service checks the record's unit (rule `scoped-check`, which also refuses a unit-level permission typed
  `Permission`).
- **List**: `principal.scope(&NOTES_READ, Note::ORG_ID, Some(Note::OWNER_ID))?` as a filter (`None` when there is no
  owner column; `own` then means `unit`).
- **One record**: `principal.require_at(read, &NOTES_READ, OrgTarget::owned(org, owner))` (or `unowned(org)`); answer
  404 on `org_out_of_scope`, never reveal that it exists.
- **Write**: `principal.require_write_at(&transaction, &NOTES_WRITE, target)` inside the write transaction; it also
  refuses a unit that is pending, suspended or archived (`org_frozen`). Before the transaction (an upload) use
  `require_write_at_unlocked(&tenant.db().read(), …)`, never `require_at`. Jobs and event handlers call
  `OrgTree::ensure_writable(&transaction, tenant.id(), org)`. To show which of many units are closed, one call:
  `OrgTree::frozen_among(&read, tenant.id(), &units)`.
- **Create**: the caller names `org_id`, or `principal.default_unit(&tenant.db().read_latest(), &NOTES_WRITE).await?`
  picks their only unit (422 `org_required` when they have several; for a unit-bound API key only the part of each
  grant inside the key's unit counts, 403 `org_out_of_scope` when none does).
- **Inherited settings** (time zone, currency, policy): `Manifest::org_settings` with
  `OrgSetting::new("shop.return_days", "…").with_default("30").with_schema(…).checked(check)`; the `organizations`
  module stores them; read with `OrgDirectory::setting(tenant, unit, key)`. Do not copy them into your tables.
- **Values units override** (a chain price changed by one store): a row per unit, `OrgTree::ancestors` (nearest first)
  and `unstable::tenancy::nearest`.
- **Branch leak test**: `TestApp::builder(…).member(token, user, org, &[("notes.read", Scope::Subtree)])` on sibling
  units, then `autoxide_testkit::branch_leak_check(&app, "south", marker, &[("id", id)])` returns no leak.

### One site per unit

A tenant can attach a verified domain of its own to a unit (`PATCH /api/v1/kernel/domains/{id}`), so each store has its
own site. A handler, `public` ones included, takes `RequestDomain` to know which site the request came through:

```rust
async fn list_products(
    State(service): State<Arc<Shop>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(page): Query<PageQuery>,
) -> Result<Page<Product>, Error> {
    service.public_products(&tenant, domain.org(), page).await // `None`: the whole tenant
}
```

- `org()` is `None` for a domain of the whole tenant (`name()` still gives it) and for a request that did not come
  through a domain of its tenant: the server's common address, another tenant's domain with the `Autoxide-Tenant`
  header naming this one, `single` mode. A page on
  the store's domain that calls the API at the common address counts as the common address: serve the API on the
  store's domain too, or let the page name the unit in a parameter.
- Anyone can send any `Host`: the unit chooses which **public** data to show, never what the caller may do. Take the unit
  of a record someone writes from it only where the public could name any unit anyway (a contact form).
- The unit may be the root (the whole tenant; e.g. after a split), suspended or archived: filter by
  `OrgTree::subtree`, not by equality, and check the unit as for any other `org_id`.
- Changes to a domain reach the other servers within `AUTOXIDE_TENANCY_CACHE_SECONDS`.
- In tests: `TestAppBuilder::domain_on(tenant, "north.store.test", org)` gives a verified domain attached to unit `org`
  (no module that keeps the tree is needed, and the unit is not checked), `domain(tenant, "store.test")` one of the whole
  tenant; then `app.get(…).host("north.store.test")`.

### Splitting and merging tenants

Staff can split a branch into its own tenant or merge tenants
([OPERATIONS.md](OPERATIONS.md#splitting-a-branch-into-its-own-tenant-and-merging-tenants)). Declare how each tenant-level
table travels in `Manifest::relocation` (stable tier: `autoxide_kernel::tenancy::{Relocation, OnSplit, CombineRow}`).
**No run starts while a module leaves a table out** (`tenancy.relocation_table_undeclared` names the module and the
tables), except the tables the kernel knows for certain: its helper tables (`<module>_events`, `_jobs`, `_throttle`,
`_antispam_nonces`) and tables with a UUID `org_id`, which go with the unit (declare them anyway: the plan warns). A
declaration that names a missing column or a parent that cannot lead blocks runs too. Limit: control-plane tables do not
travel; their rows stay under the old tenant's id.

```rust
.relocation(
    Relocation::new()
        .by_org(&["shop_orders"])                              // goes with the unit in `org_id`
        .follow("shop_order_lines", "order_id", "shop_orders") // goes with its parent row, at any depth
        .follow("shop_order_tags", "order_id", "shop_orders")  // a join table follows the side that decides
        .referenced("shop_tags", "shop_order_tags", "tag_id")  // copied when a row that goes points to it
        .copy_on_split(&["shop_settings"])                     // the new tenant gets a copy
        .stay(&["shop_customers"])                             // personal data stays
        .one_per_tenant(&["shop_state"], OnSplit::Stay)        // one row per tenant: see below
        .ephemeral(&["shop_carts"])                            // never moves, deleted by a merge
        .sealed("shop_settings", "api_key", "shop.api_key", "id"), // sealed with `Sealer`
)
```

Rows keep their primary keys; only `tenant_id` changes. A child row holds its parent's id with or without a foreign key;
the migrations create the child table after its parent.

**What the branch uses but does not hold.** `by_org` and `follow` move what is inside the branch. Three more cases, all
about a split (on a merge every row goes):

| The rows | Declare | On a split |
| --- | --- | --- |
| A catalog, author profiles… kept at a unit above and used below | `.shared_tree_from_above("shop_category", "parent_id", &[("shop_product", "category_id")])`, or `shared_from_above` for a flat table | The rows above the branch that a row which goes points to are copied, with the rows above them in the tree. Nothing else comes |
| A block list, limits… set at a unit above and binding below | `.binding_below(&["shop_block"])` | Every row above the branch is copied: the split lifts no restriction |
| Rows about a record of any module (`record`: `blog.post:<uuid>`, or `user_id`) | `.by_record("shop_comment", "record")` | They go with the record, and are copied when it is |
| Things several rows use (media) | `.held_by("shop_media", "shop_media_use", "media_id")` | A thing goes with the last row using it. While a row that stays uses it, it is copied. One nothing that goes uses stays |

- A copy keeps its primary key; its `org_id` becomes the root unit of the new tenant (`NULL` stays `NULL`). The source's
  row does not change. Rows that `follow` a copied row are copied. The plan counts copies as `kept`.
- Use `(tenant_id, id)` as the primary key of such tables. With `id` alone, two branches that share a row cannot be split
  into the same database (plan conflict `taken`).
- Two rows that would hold one unique key at the new root (`(tenant_id, org_id, slug)`) are a `unique` conflict: the
  operator renames or deletes one.
- A row of another branch is never copied: the plan warns `relocation_shared_elsewhere`.
- A record key without a UUID (`blog.page:home`) tells nothing: its rows stay (`relocation_records_unknown`).

**Files.** Attach a file to the record that shows it (`autoxide_files::api::Attachments`), even when the record also has
a `file_id` column: `files` moves and copies by attachment, and a file nobody attached stays with the source tenant. The
file id does not change, so the column stays right. Do not store a public address: ask `Files::public_files` (an address
given out before the split still works).

**Jobs that wait** (`EnqueueOptions::run_at`, retries). Due jobs run before anything is copied; the others go nowhere by
themselves. Declare every kind the module queues for a tenant, those meant to run at once too (a failed attempt waits):

```rust
.follow_jobs("blog.publish", "post_id", "blog_post") // the payload's `post_id` is `blog_post.id`: runs where the post is
// Only prepares the tenant's own copy of the row (scan, thumbnail): a copied row takes a copy of the job along.
.copy_jobs("blog.draw_cover", "post_id", "blog_post")
.stay_jobs(&["blog.refresh_report"])                 // work of the whole tenant: stays on a split, goes on a merge
.ephemeral_jobs(&["blog.expire_draft"])              // about data that goes nowhere: never runs after a merge (`relocation_jobs_left_out`)
```

Each runs once, at its time, never while the split or merge is under way. When the record is only copied, the job stays
with the source tenant (`copy_jobs` aside). On a merge a job whose
`unique_key` a waiting job of the receiving tenant holds is dropped as the same work. A kind nobody declares stays on a
split and never runs after a merge; the plan warns (`relocation_jobs_undeclared`) and `relocation_violations` names it.
The handler finds its record under the tenant of the job (`JobContext::tenant`), never under a tenant id in the payload.

**Links in mails already sent.** The token names the tenant that issued it. For a link that must keep working (unsubscribe,
withdraw a consent, a shared download) look in every tenant of `TenantDirectory::link_tenants`:

- a token whose hash is stored: the row moved or was copied with its table; the first tenant that has the hash is the one;
- a signed token: verify it once with the keys of `link.issued_by()`, then look for the record it names. Sign the time of
  issue too and pass it to `issued_at`, so a token issued after a split never reaches the new tenant.

The tenants follow the order of the splits and merges: a branch that left a tenant before the data came to it is not one of
them. After a merge the answer is exact. After a split a row that was *copied* is found at the source tenant first; a refusal
that must bind both sides goes through all the tenants instead of stopping, then
calls `ensure_complete`, which fails while one of them does not serve (the sender tries again). Keep `resolve_link_token` for links that sign
someone in, reset a password or accept an invitation: they end with the tenant that issued them.

**One row per tenant** (a state, a lock row, totals; unique key: `tenant_id` alone): on a split `OnSplit::Copy` or
`OnSplit::Stay`. On a merge the row moves when the receiving tenant has none. When both have one:

| Declaration | Result |
| --- | --- |
| `one_per_tenant(&[…], …)` | the receiving tenant's row stays; the merged tenant's is dropped with the rows that `follow` it (plan: action `drop`, warning `relocation_rows_dropped`) |
| `one_per_tenant_combined(table, …, hook)` | the `CombineRow` hook folds the merged tenant's row into the receiving tenant's, exactly once per run, in the transaction of the copy (plan: action `combine`), and points the rows that `follow` it to the receiving tenant's row. An error refuses the merge |
| `stay`, `copy_on_split` | conflict `one_per_tenant` in the plan: the merge does not start |

A key without a UUID (`(tenant_id, name)`) means the same on both sides only by name: when both tenants have it, a merge
keeps the receiving tenant's value and warns `relocation_rows_existing`.

**Test it** with the test kit, on both databases:

```rust
let app = TestApp::builder(test).module(crate::module()).tenant("acme").placement("spare").build().await.unwrap();
assert_eq!(autoxide_testkit::relocation_violations(&app).await.unwrap(), Vec::<String>::new());
// … units with `OrgTree::insert`, rows through the module's own API …
let north = app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
// … parent, child and join rows of the branch are in `north.db()`, none is left at `acme` …
let acme = app.merge_tenant("acme-north", "acme", root).await.unwrap();
```

The rest of this section is the unstable tier (`unstable::tenancy`). A table with its own handling (a
hash chain) implements `RelocateTable` (`Relocation::custom`), as `audit` does. A rule about the whole run (a cap
the receiving tenant would exceed) is a contributed `RelocationCheck`, as `webhooks` does: its refusals block the plan
and the start, and stop the run before anything is copied. Override `applies` to skip the kinds the check does not
concern (`webhooks` checks merges only), so those runs do not load the moving ids for it. A turned-off module's rows
move too: register the same check in `Module::dormant` with `context.relocation_check`; it is asked only when the
source database has the module's tables, and `RelocationContext::target_has_module` tells whether the target has them.

**A merge never widens access at the receiving tenant.** A row that applied to the whole merged tenant (a recipient of
every event, a tenant-wide grant, a way to sign in) would apply to the whole receiving tenant. Answer
`RelocationCheck::narrow` with a `Narrowed`: `write` limits the row to the branch (`RelocationContext::merged_root`, the
unit the merged tenant becomes) or brings it turned off, `leave_out` keeps rows (and those that `follow` them) from
coming, `warn` tells the operator in the plan. When leaving a row behind does harm (a ban would be lifted), refuse the
merge in `refusals` and say what to do first. `webhooks` and `auth` do this. `ephemeral` tables need nothing. The hook is
asked for the plan, at the end of the freeze step and by the copy, and must depend on the rows of the two tenants alone;
an answer that does not fit the tables ends the run with nothing copied. When the receiving tenant's own row must change
because of what arrived (a file both have, hidden by a record of the merged tenant), do it in `complete_merge`, in the
transaction of the copy; never widen anything there. `files` does this.

**A split must not lift a restriction.** Rows travel by unit, so one that binds the people of the branch from outside it
stays behind. When it is a row of a unit above the branch, declare the table `binding_below`. For the rest (a ban that
comes from a role held elsewhere), write it for the new tenant in `RelocationCheck::complete_split`: it gets the new
tenant's handle in the transaction of the copy, once the rows of the branch are there, and `RelocationContext::moved`
tells which units and rows go, `leaves` which of them the source keeps no row of. The other way round, `keep_on_split`
keeps at the old tenant a restriction held in the branch, before the clean step deletes the branch's rows. `split_warnings` tells the operator in the
plan. `auth` does all three.

**Work that cannot wait until after the run** goes in `RelocationCheck::before_freeze`: what the module could no longer tell once rows
of two tenants are together, or part of them left. It is asked for each tenant that will freeze, while it still serves; record events
or queue due jobs and return `true`, and the freeze step waits until they ran. Return an error when it cannot be done yet: nothing is
frozen, and the job of the run asks again every 5 minutes, for a day at most. `privacy` does this.

Two tenants that grew apart can hold the same built-in row under a unique name (an `admin` role): a merge would stop on a
`unique` conflict. Declare `.merge_remap("x_roles", &[("x_members", "role_id")], hook)`: on a merge, the `MergeRemap`
hook returns one-to-one `(merged tenant's id, receiving tenant's id)` pairs read from both tenants; the kernel does not
copy a mapped row nor the rows that follow it (the receiving row's own children win), and rewrites the listed references
(and those of a `referenced` table on it) to the receiving tenant's row. Keys are compared with the receiving tenant as
rewritten, so a rewritten reference that collides on a unique index there is a plan conflict. The hook is asked by the
plan and at the end of the freeze step; the copy and verify steps use the answer stored then. A pair whose target row does
not exist (`tenancy.relocation_remap_missing`) or an answer that breaks the contract
(a `tenancy.relocation_remap_*` code naming the broken rule) blocks the run. Contract details: `MergeRemap`.

### Sandboxes

A sandbox is a test copy of a tenant: its configuration, none of its personal data
([guide](guides/sandbox.md)).

- **Partners are simulated by the kernel** for every contract it wraps (`SmsSender`, `WebPushSender`,
  `MobilePushSender`, `Mailer`). Do not branch on `TenantContext::is_sandbox()`; a partner contract your module
  defines swaps in its simulation in one place.
- **Copy configuration** with a contributed `SandboxCopy`, run once while the sandbox is created: write through your
  own service (`context.principal`), skip what `copied(context.sandbox, kind, id)` already finds, record each copy with
  `link_copy`, skip and log a row that cannot be written. Never copy users, orders, ledgers, documents, private files,
  secrets or partner accounts.


### Rebuilding a table

SQLite's `ALTER TABLE` cannot change the type or nullability of a column, the primary key or a constraint. Use
`plan.rebuild_table(Rebuild::to(Table::new("shop_order")…))` with every column and constraint the table has afterwards;
it runs on both databases and keeps the rows, the rows of other tables that reference them, and the indexes and triggers.

- Do not put it together from `create_table`, `drop_table` and `rename_table`: on SQLite `drop_table` applies the
  `ON DELETE` of the foreign keys that reference the table, as deleting its rows would.
- Declare everything the table keeps: a `CHECK`, `UNIQUE`, default or foreign key of its own that is left out is gone.
- A column left out must be named: `Rebuild::to(…).drop_column("legacy_code")`. Drop an index that uses it first
  (`plan.drop_index`), else the migration fails with `kernel.migration_rebuild_used`. The body of a Postgres trigger
  function is not checked: change it in the same migration.
- Values are copied as they are; a new column type converts them by the rules of each database, which differ. Convert
  them, or fill a column that becomes `NOT NULL`, with a [data step](#data-steps) before the rebuild.
- Give the rebuild a migration of its own: on SQLite foreign keys are off while that migration runs, so a `DELETE` in it
  does not cascade. Rows left referencing nothing fail it with `kernel.migration_foreign_keys`, and nothing changes.
- On Postgres it copies every row under an exclusive lock and does not keep grants, comments, storage parameters,
  extended statistics, publications, rules, `REPLICA IDENTITY` or `UNLOGGED` of the table; it refuses a table with row
  level security, partitions or a view on it (`kernel.migration_rebuild_lossy`). For such a table, or a large one, use `alter_table` there and rebuild on SQLite only
  (`match plan.backend()`).

### Data steps

A column computed in Rust (a folded search column, a normalized code) added to a table that has rows needs a data step
that fills the existing rows: `plan.data(Fill)` after the `add_column`, where `Fill` implements `DataStep`. Its
`MigrationDb` runs in the migration's transaction, across every tenant.

1. Declare a private record (no `pub`) **in the migration file**, with only the columns the step reads or writes as
   they are at that migration, a `#[record(primary_key)]`, and no `soft_delete` (trashed rows are filled too). Never
   use the module's own records: they follow the current schema, and a migration runs on the schema of its own time
   forever. Do not list it in `Manifest::records` (`cargo autoxide check` does not ask for private records in
   `src/migration/`).
2. Read in batches by key and write each batch back with `update_by_key`, which sends one `UPDATE` per batch (not one
   per row), writes only the listed columns, and matches a tenant record on `tenant_id` and the key together:

   ```rust
   let mut after = Uuid::nil();
   loop {
       let rows = db.find::<Row>().filter(Row::ID.gt(after)).order_asc(Row::ID).limit(500).all().await?;
       let Some(last) = rows.last() else { return Ok(()) };
       after = last.id;
       let filled = rows.into_iter().map(|row| Row { name_folded: fold(&row.name), ..row });
       db.update_by_key(filled, [Row::NAME_FOLDED.updated()]).await?;
   }
   ```

   A step that adds rows (one price span per product) calls `db.insert_many(rows)`; each row carries the `tenant_id` of
   the row it comes from.
3. Compute the values from the row only, so a step that runs again gives the same result.
4. Test it with `TestDatabase::run_upgrade` (rows written in the released shape, the upgrade, a rollback and the
   upgrade again), on both databases.

Hand-written SQL (`db.sql(…)` with `autoxide_kernel::unstable::db::SqlQueries`) is left for what records cannot
express (copying a table, a set-based `UPDATE … SET a = b`).

## Service

`src/service.rs` holds every rule. It takes the `TenantContext` and an `Actor` (`Actor::from(&principal)`). Each
write records its event in the same transaction: `Outbox::record(&transaction, &tenant, actor, subject, &event)`.

## Permissions

`Permission::new("<module>.<action>", "…")` in `src/permissions.rs`, returned from `Manifest::permissions`. Check
permissions, never role names; administrators build roles from them. Risk (`read`, `write`, `destructive`,
`sensitive_data`, `money`) follows from the name (`….read` is `read`, others `write`); change it with
`.with_risk(Risk::Destructive)`. Commands that hand out access: see `weighing_caller` in [`ACCESS.md`](ACCESS.md).

## REST API

Handlers live in `src/http.rs` (`modules/notes/src/http.rs`), carry `#[endpoint(…)]`, are listed in `routes![…]`
and registered with `context.routes(…)`. A module declares only the tail; it is mounted under `/api/v1/<name>`.

- **Who may call** is part of `#[endpoint]`: `permission = "notes.read"` (or a list), `signed_in` or `public`.
  The handler checks first, before reading input: `principal.require(&NOTES_READ)?`. A public endpoint where
  signed-in callers see more takes `Option<Principal>`. `approval = "agent"` makes an AI agent's call wait for a
  person, who sees every field of the command ([`guides/mcp.md`](guides/mcp.md#commands-that-wait-for-a-person)):
  when only some bodies are risky, add `approval_unless(granted = false)`: a body holding exactly those values runs at
  once (its tool: `.requires_approval_for_agent_unless("granted", false)`, feature `unstable`), and
  `principal.approval()` (feature `unstable`) tells who approved the command, to keep with the record;
  mark a secret request field `#[schema(write_only)]` (or `format = Password`) so it is masked. For a command on a
  record people edit, take `if_match: IfMatch` and document the `If-Match` header: the kernel then makes the agent name
  the version it read (428), shows it to the person and, when the record changed before the approved command ran, turns
  your 412 into `kernel.approval_outdated` (nothing done, ask again). A command that creates the record the first time
  and replaces it afterwards takes [`Precondition`](#create-or-replace) instead.
- **Only a signed-in person** (the service refuses API keys): declare `extensions(("x-session-only" = json!(true)))` in
  `#[endpoint]`, so OpenAPI lists `bearer` without `apiKey`; refuse the key before looking anything up, so the answer
  does not tell which records exist.
- **A `POST` that only reads** (its input does not fit a URL: a check, a preview): register it with
  `Routes::reads_only()`, else callers with read-only access get 403 `read_only_access` and a read-only tenant refuses
  it. Only for a handler that saves, sends and queues nothing; `checks.reads_only().merge(writes)` marks the routes
  added so far. Its MCP tool is `.read_only()`.
- **Docs**: a `///` summary, the permission, and a `description` for every response naming its error `code`s —
  English, for callers.
- **Input**: JSON bodies with `ValidJson<T>`. A field the service checks is checked only there; the service collects
  every problem into one `Error::validation(…)`.
- **Output**: `Data<T>`, `Created::new("/<name>/<id>", …)` (201 + `Location`), `Page<T>` for every list, or an
  `Error` (RFC 9457).
- **Public reads and secrets**: a `public` endpoint whose answer any caller may cache returns
  `PublicCache::revalidate(body).with_etag(Some(format!("\"{version}\"")))` (`autoxide_kernel::http`): the kernel turns
  it into the operator's CDN policy with `Vary`, answers `304` when `If-None-Match` matches, and never serves `public`
  to a signed-in request. `PublicCache::new(body, seconds)` picks the age itself (only for bodies independent of the
  language). `PublicCache::revalidate_for(body, seconds)` is `revalidate` for content known to change in `seconds`
  (a banner or promotion with a start / end time): the CDN never keeps it past that. Do not use it for data that depends on who asks. An answer holding a secret shown once is
  `NoStore(Created::new(…))`: `Cache-Control: no-store`, and the idempotency layer does not keep it. `Routes::no_index()` (like `Routes::no_store()` for
  `Cache-Control: no-store`) puts `X-Robots-Tag: noindex` on every response of the routes added so far, errors raised
  before the handler included: for public pages not meant to be found (draft previews, signed links).
- **Lists**: keyset pagination — `Find::page` + `PageQuery`, `Find::page_by` (other sort column, index on
  `(column, id)`), `SortChoicePageQuery` for `sort` (`modules/notes/src/listing.rs`: sort choice + title search, each
  sort with its index in `migration/m0001_create_note.rs`). No `OFFSET`. The `q` box filters titles with `LIKE`: [Search](#search).
- **Versions**: a changeable record has `updated_at`; return `Tagged { version: row.updated_at, data }` (adds
  `ETag`); the update takes `if_match: IfMatch`, passes `if_match.expected()?` (or `.required()?`: 428 when missing)
  to the service, which answers `version::changed()` (412) when no row matched. `If-None-Match` → 304 needs no code.
  The tool of the same update takes `version` (`version::expected`), and the response carries it (`version::text`)
  (`modules/notes`: `NoteResponse::version`, `update_note`). `cargo xtask check` and `cargo autoxide check` (`mcp-parity`) require it wherever the
  REST operation documents `If-Match`. An answer that is not exactly the record (a list, a status with live counters)
  carries `version` in its body instead of an `ETag`.
- <a id="create-or-replace"></a>**Create or replace** (`PUT` on a fixed address): a caller who saw no record has no `ETag`,
  and says so with `If-None-Match: *`. Take `seen: Precondition` (`autoxide_kernel::unstable::version`), not `IfMatch`,
  and document both headers:

  ```rust
  params(
      ("If-Match" = Option<String>, Header, description = "The `ETag` you read. …otherwise `412`."),
      ("If-None-Match" = Option<String>, Header, description = "`*`: there was no record when you looked. …otherwise `412`."),
  )
  // Service, in the write transaction, after a lock that two first writes both take:
  transaction.lock_key("crm.profile").await?;
  let current = transaction.find::<Profile>().filter(…).one().await?;
  seen.check(current.as_ref().map(|row| row.updated_at))?; // 412 `precondition_failed`
  ```

  With `approval = "agent"` the agent must send one of the two (428); the person sees `@if_match` or `@if_none_match`, and
  a record created meanwhile answers `kernel.approval_outdated`. A handler that takes `IfMatch` answers `If-None-Match: *` with
  412: it only changes a record that exists. A tool passes `IfMatch::from_value(version).into()`.
- **Sending a file**: `Download` for content already in memory (an export of a few rows). A larger file, or one whose
  size a user decides, is a `StreamedDownload`, never held in memory: take `range: RangeRequest` as an input of the
  handler and answer the `Range` of a client that resumes an interrupted download:

  ```rust
  let opened = attachments.open(&tenant, &record, file_id).await?; // autoxide_files::api::Attachments
  let info = opened.info;
  Ok(StreamedDownload::new(opened.content, info.content_type, info.name)
      .etag(format!("\"{}\"", info.sha256))
      .cache_control("private, no-store")
      .resumable(range, info.size)) // 200, 206 or 416, with Content-Length and Accept-Ranges
  ```

  Declare 200, 206 and 416 (code `range_not_satisfiable`) in `responses`. `IsHead` tells a `HEAD` from a `GET` when the
  handler counts downloads; a resumed download is several requests, so count on something else than requests when each
  one is paid for. A list turned into a CSV: build the `ByteStream` page by page.
- **Files the module stores itself**: `Storage::get_range` for byte ranges; `Storage::keys_with_prefix("<name>/")` (`modules/files`).
- **Breaking change**: a new endpoint, the old one in `Manifest::deprecations`. `cargo xtask api-diff` reports
  breaks (refuses them from `1.x`).

### Public forms

An endpoint strangers write to (contact, sign-up, comment) uses three parts of the stable contract: a body limit of its
own, `antispam::SpamGuard` (signed form token, ALTCHA challenge, honeypot, one record per token) and `throttle::Throttle`
(limits counted in the database, per tenant). Compiled and tested in `crates/kernel/tests/integration/public_form.rs`.

```rust
// migration: the tables behind both; the kernel deletes their old rows by itself
helper_tables(plan, "forms", &[HelperTable::Throttle, HelperTable::AntispamNonces]);

// Module::start
let hour = Duration::from_secs(3600);
let contacts = Arc::new(Contacts {
    guard: context.require::<SpamGuard>()?,
    limits: Limits::default()
        .ip(Some(Throttle::new("forms", 20, hour)?))      // per address block
        .email(Some(Throttle::new("forms", 5, hour)?))
        .user(Some(Throttle::new("forms", 60, hour)?)),   // a signed-in caller, who skips the rest: required
});
let form: Routes<Arc<Contacts>> = routes![contact];
context.routes(form.body_limit(64 * 1024).no_store().merge(routes![/* the others */]).with_state(contacts))?;

// service; the handler is `public` and takes `Option<Principal>`, `ClientInfo`, `ValidJson<ContactRequest>`
let submission = Submission::new("forms:contact", client) // <module>:<form>
    .principal(principal)
    .honeypot(input.website.as_deref())                   // a field the page hides from people
    .form_token(input.form_token.as_deref())
    .challenge(input.challenge.as_deref())
    .email(Some(&input.email))
    .content(Some(&input.message));
let checked = self.guard.check(tenant, &submission, &self.limits).await?; // BEFORE the write transaction
let held = match &checked.verdict {
    Verdict::Accept => false,
    Verdict::Quarantine { .. } => true,            // store it, held for review
    Verdict::Discard { .. } => return Ok(()),      // store nothing
};
let transaction = tenant.db().begin_write().await?;
transaction.insert(Message { id, held, /* … */ }).exec().await?;
match checked.claim(&transaction, Some(&id.to_string())).await? { // INSIDE it: a token makes one record
    Claim::New => transaction.commit().await,
    Claim::Replay { .. } => transaction.rollback().await,         // a resend: already stored
}
```

- Answer the same (`Queued`: 202, no body) whatever the verdict, so a bot learns nothing. Only errors a person can act on
  leave `check`: `400 antispam.*` (reload the form), 429 for a signed-in caller. Name them in the endpoint's `responses`.
- The page fetches `GET /api/v1/antispam/token?scope=forms:contact` when it SHOWS the form (never into cached HTML),
  solves `challenge` with the ALTCHA widget when it is not `null`, and sends both. The installation turns the challenge
  on (`AUTOXIDE_ANTISPAM_CHALLENGE=altcha`); the module changes nothing.
- A used token gets through `check` and is caught by `claim`: between them do nothing costly and nothing that leaves the
  transaction (a mail, a partner call) — record an event or enqueue a job in the transaction.
- A limit of your own on any endpoint, before a write transaction, never inside one: over the limit is
  `Ok(Outcome::Limited)`, not an `Err`, so match on it:

  ```rust
  if let Outcome::Limited { retry_after } = throttle.hit(tenant, &address_key("lookup", ip)).await? {
      return Err(Error::too_many_requests("forms.rate_limited", "Wait {seconds} seconds, then try again.")
          .with_param("seconds", retry_after)
          .with_retry_after(retry_after));
  }
  ```

  The key of an address always comes from `address_key` (rule `address-key`).
- Tests: `.setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")` (a form sent within 3 seconds is held for review), then
  fetch the token through `TestApp`.

## MCP tools

`src/tools.rs` (`modules/notes/src/tools.rs`): `Tool::new(name, description, handler)`, registered with
`context.tools(…)`. A tool calls the same service method with the same permission as REST (`.requires(…)` or
`.for_any_signed_in()`); where REST limits by scope, it passes `principal` to the service.

- Hints: `.read_only()` (callable with a `read` permission), `.destructive()`, `.idempotent()`, `.open_world()`
  (reaches outside systems), `.titled("…")`, `.requires_approval_for_agent()`.
- Lists take `PageInput` and return `Page<T>` (`pagination`). Return typed values (`Schema` structs, `Page<T>`,
  `mcp::Deleted`), never `json!` — the `outputSchema` comes from the type (rule `mcp-tool-contract`).
- Background work: `.runs_in_background(Background::new(…))` (unstable tier). Missing plain fields:
  `.asks_for(&["title"], "…")` — never for a password, key or payment detail.
- A person or an agent? `principal.via_mcp()` is true for every call through `/mcp`, the kernel's tools included, and
  in work that runs later from its snapshot (the rows of a bulk import started with `kernel.create_import`); a client
  cannot set or drop it. `principal.actor_kind()` tells the credential (`Agent`: an agent's API key or OAuth client),
  over REST and GraphQL too. "A person did this directly" = `actor_kind() == ActorKind::Human && !via_mcp()`. Events
  recorded with `Actor::from(&principal)` carry both (`event.actor.kind()`, `event.actor.via_mcp`). A subscriber that
  calls code taking a `&Principal` rebuilds it with `Principal::from_actor(&event.actor, event.tenant.id())`: same person,
  credential and MCP mark, no permission at all; use it only to say who acts, decide nothing from it. Work that needs the person's permissions keeps `principal.snapshot()`
  in its job and calls `recheck`.
- **Resources** (`context.mcp_resource`): `McpResource::text(…, include_str!("guide.md"))` or
  `McpResource::schema::<T>`, named `autoxide://<module>/<path>`. **Prompts** (`context.prompt`): `Prompt::new(…)`
  with `.uses("tool")` for each tool it leads to, user input inside `arguments.fenced(…)`. A wrong declaration stops
  the server at start.
- Breaking change: a new tool, the old one as `Deprecation::tool(…).successor(…)` in `Manifest::deprecations`.

Everything a module declares is listed at `GET /api/v1/kernel/modules`; GraphQL fields come from the REST handlers
([graphql](openapi.json)). After changing the API or settings run `cargo xtask regen` (this repository) —
`docs/openapi.json`, `docs/mcp-tools.json`, `docs/events.json`, `.env.example`.

## Input size and cost

A request must not cost far more than its size. The kernel caps what it can; per-item work is the module's budget.

- [ ] **Bytes**: bodies stop at `AUTOXIDE_HTTP_BODY_LIMIT_BYTES` (1 MiB); a route that needs more (an upload) or less
      ([a public form](#public-forms)) says so with `Routes::body_limit(bytes)`: 413 `payload_too_large` beyond it.
- [ ] **Items**: every JSON array (items) and object (keys) of a `ValidJson<T>` body or tool input holds at most
      `Validate::MAX_ITEMS` (1000), checked before parsing; tools show it in `inputSchema`. Raise it only for a bulk
      endpoint, with `#[validate(max_items = N)]` on `T` (the outermost input type; on a nested struct it has no
      effect) and a comment saying why; OpenAPI then shows `x-max-items` when the handler names `ValidJson<T>`
      directly (not through a type alias). Still state the field's real bound (`#[validate(length(max = …))]`) when it is lower.
- [ ] **Strings**: every free-text field has `#[validate(length(max = …))]`; a body read as raw bytes (`Body`,
      `RawBody`) gets its own byte and item caps.
- [ ] **Write transactions**: no network calls, password hashing or heavy computation inside
      ([Tables](#tables)); do the work first, then write.
- [ ] **Lists**: always `Page<T>` with keyset pagination ([REST API](#rest-api)); never return or load an unbounded
      set.
- [ ] **Nested loops** over caller data (each item against each other, each item against stored rows) have a
      budget: a counter of steps checked inside the loop, or a cap low enough that the worst case is cheap. Prefer a
      set or map lookup over comparing pairs.
- [ ] **Filters and expressions** sent by callers (search syntax, rules, patches) have caps on length, nesting depth
      and number of terms, checked before evaluation.

## Events

Declare in `src/events.rs`, return from `Manifest::events`. The payload type implements `Event` and derives
`Serialize` + `Schema`; its JSON Schema goes into `docs/events.json` (rule `event-payload`; `EventInfo::new` without a
type is left only in experimental modules). Example: `modules/auth/src/events.rs`.

```rust
#[derive(Debug, Serialize, Schema)]
pub(crate) struct NoteCreated(pub Change<NoteRef>); // {"before": …, "after": …}; ids only, never content or a secret

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

pub(crate) const NOTE_CREATED: EventInfo = EventInfo::of::<NoteCreated>("A note was created.").about_unit();
```

- Keep the payload to ids and the few fields receivers need: it goes into the outbox, the audit log and webhooks. User
  content (a note's title or body) stays in the module's table. A payload that does carry personal data (an email, a
  name) is declared `.personal(<MODULE>_READ_PERSONAL)`, as in `auth`; add `.hashed(&["after.email"])` for the fields
  the audit log must keep only as a hash.
- Subscribers (`context.subscribe`) must accept the same event twice and events in any order: a later event can arrive
  first, so compare `occurred_at` (or a version in the payload) with what you stored. `Delivered::origin` names the
  request that recorded the event (request id, client IP and port), `None` outside a request. Each module is retried on its own (2, 4, 8…
  seconds, at most an hour apart; after 10 attempts to the dead-letter queue, except `privacy::USER_DELETED`, retried
  hourly until it succeeds); an error, panic or run past 50 seconds does not stop other modules.
- An event about one unit carries `org_id` (top level or inside `before` / `after`); `Delivered::org_id()` reads it.
- `.activity("{actor} created …", PERMISSION)` gives a readable history line; `.streamable(PERMISSION)` pushes it on
  `GET /api/v1/kernel/events/stream` to everyone with that permission.
- Changes: a new event (`notes.note_created_v2`), the old one `.deprecated("YYYY-MM-DD", "…_v2")` and still
  published until the next major. A new `Option<T>` field needs nothing; a new required field is a break.

## Other modules

Publish a trait in `src/api.rs`, `context.provide::<dyn Trait>(…)` in `start`; the user calls
`context.require::<dyn Trait>()` and is registered after you. Core services work the same way: `dyn Mailer`
(`mail`), `dyn Storage` (`files`). A module ships fakes for tests in `api::testing` behind a `testing` feature
([tests](#tests)).

**Used if present.** A trait the user runs without: the user declares `Manifest::optional::<dyn Trait>()` and reads
`context.optional::<dyn Trait>()?` (`Option`) in `start`; the provider declares `Manifest::provides::<dyn Trait>()`
and starts before the user whatever the registration order (a module from another repository plugs in this way).
Neither names the other in `depends_on`. Example: a virus scanner for `files` (`autoxide_files::api::Scanner`).
A module that declares `provides` must publish the trait in every `start` (not depending on its configuration):
leave the module out with `AUTOXIDE_MODULES` instead. Do not write `context.require::<…>().ok()` for a trait you can
do without: if a module publishes it after you asked and found nothing, the start fails.

**When a tenant's plan may leave the other module out**, take `context.later::<dyn Trait>()` in `start` and, while serving,
`handle.for_tenant(&tenant).await?`: `None` when nobody publishes the trait **or this tenant's plan does not include the
module that does**. One check, one meaning: "this tenant does not have it". The provider checks nothing.
`context.later_contributions::<dyn Trait>()` has the same `for_tenant`. `get()` and `all()` ignore plans: only for what no plan
may turn off (erasing a person's data, a consent, a virus scan). `require` and `optional` ignore plans too: use them for a
module every tenant has (`always_enabled`), or when your own module is useless without it and is sold with it. `later` also
serves two modules that need each other: neither can start first.

The kernel already refuses your own routes, tools, jobs, events and inbound webhooks for a tenant whose plan leaves your
module out. Only a public endpoint that finds the tenant from a link's token asks itself:
`TenantDirectory::module_enabled(&tenant)`.

**Records others attach things to** (`autoxide_kernel::unstable::resource`): `context.resource_type("shop.item",
resolver)` (exists, public, title, path, `Resource::image`; `resolve_many`, `has_children`, `children` have defaults);
`Manifest::resource_events` maps your events to `ResourceChange::Closed` / `Removed`;
`context.badge_source(kind, &["seller"], resolver)` gives author badges (stable codes).

**Files on your records** (`autoxide_files::api`, stable). `Attachments` links uploaded files to a record
(`<module>.<kind>:<id>`). `Files::public_files` gives the addresses of public ones, up to 200 per call; for an image also
its width and height and the thumbnails that exist, narrowest first, enough for a `srcset` (do not guess `?variant=`
addresses: a small or animated image has none). When the record goes, or its content
must come down, detaching is not enough: a public file stays open at its address. Keep a `RecordFiles` in the service
(`RecordFiles::new(context)` in `start`, `RecordFiles::dormant(context)` in `dormant`):

| When | Call |
| --- | --- |
| The record is deleted for good; a person asks for their data to be erased | `withdraw(&tenant, actor, &record, Which::All)`, or `Which::Only(&[portrait])` |
| A complaint or an authority's order, the record stays | `hide(…)`, then `show(…)` to undo it |
| The record goes to the trash; it is restored | `hide(…)`; `show(…)`, unless something else still hides the record. Its files come back as they were |
| The order covers a file another record also shows, or one the record only borrowed | `hide(…, Which::Only(&result.still_public))` |
| The record cannot do without the file (a sold download, an accounting document) | `keep(…)`; `unkeep(…)` when it no longer needs it |
| The module makes the file itself (an invoice, a picture fetched from a partner) | `store(&tenant, actor, &record, NewFile::new(key, name, content_type, bytes))` |
| Proof of what was there must outlive the file (a reported picture, a published version) | `hold_evidence(&tenant, actor, &record, which, &case, until)`, before `withdraw`; `release_evidence(…)` |

- It needs no permission on the files and works on your module's own records only: check the caller's right to the record
  first. In a job or event receiver the actor is `Actor::system()`.
- It has its own transaction (never call it inside yours), so your change can commit and the call still fail. Queue a job in
  the SAME transaction as the change; it is retried until it succeeds. The job carries the record's id, not the call: its
  handler reads the record as it is now, then calls `withdraw` (deleted for good), `hide` (hidden for any reason, or in the
  trash) or `show`, and after `show` reads it once more and calls `hide` if it was hidden meanwhile. A late job then never
  reopens a record hidden since. Make the call right after the commit too if the files must close at once.
- For a deletion, a `Removed` event (`Manifest::resource_events`) does the same with no job: `files` withdraws the record
  when the event arrives. Emit it when the record is deleted for good, not when it goes to the trash.
- After `attach`, read the record again: if it was deleted or hidden meanwhile, `withdraw` or `hide`.
- A file its uploader made public on their own, even before attaching it, comes down with the record. The audit log says
  why, and someone who still may can make a withdrawn file public again.
- A record whose id is a user's own id is withdrawn by `files` when the account is deleted, kept files and evidence
  included: leave it out of your account-deletion handler, and put what you must keep about a person on a record with its
  own id. A file without an owner (your module stored it, or its uploader's account is gone) that no other record holds is
  then deleted for good at once, not after its time in the trash.
- **Someone else's public file**: `attach` takes a file that is public now from a caller who may not view it (a translator,
  an editor with no permission of `files`). The record *borrows* it: the uploader may still stop publishing it or delete it, and
  the record then no longer reads it; hiding or deleting the record leaves it public. While your record shows it, it stays public even if
  another record that holds it is hidden or deleted, and it survives the deletion of its uploader's account (it is
  then the record's own).
- **Name a borrowed file in `hide` only for an order that covers the picture itself**, by someone your module lets give such
  orders: it closes the file for its uploader too. For an author who hides or deletes their own article use `Which::All`.
- **`keep`** makes `DELETE /files/{id}` and the purge answer `409 files.file_kept`, for the uploader and `files.manage` too.
  Read `Kept`: a borrowed file, or one already in the trash, is not kept. It ends with the link (`detach`, `withdraw`, a
  `Removed` event).
- **`store`** follows the rules of an upload (size and type limits, quota, virus scan, thumbnails, events) without a user's
  upload. The file belongs to the record from the start, so it needs no organization unit: it goes where the record goes.
  `key` names it on the record: calling again, from a job that retries, returns the first file. `.uploaded_by(user)` makes it a
  person's own file: the user of the request, never an id only typed by a caller (`422 files.uploader_unknown` without an
  account that belongs to the tenant); `.delete_after(instant)` deletes it for good at a date, unless a record keeps it by then.
- **Public or not, to decide something**: `Files::public_now(&tenant, &ids)` answers from what was committed last. Ask it right
  before writing or sending the file out of the system; `public_files` may lag and is only for showing addresses.
- **Evidence** is a copy only your module reads (`evidence`, `open_evidence`: check first that the caller may). The file
  itself lives on as if nothing happened: its uploader deletes it and it is gone from every list and address. Hold it from a
  job (it copies the content), with a date whenever the law or your terms give one; `None` means until you release it, and
  neither `withdraw` nor `Removed` does. `Held::not_held` names what could not be held. It counts against the storage quota but is held even over it. When a person asks for
  erasure, tell them what you keep and why.
- Attach every file a record shows, at every write: a record that only stores a file's id does not keep it public.
- Mark the route or job that takes content down `allowed_while_read_only()` ([below](#work-that-must-run-while-a-tenant-is-read-only)),
  not the one that shows it again.
- This server refuses the file at once; a CDN and signed download addresses take a little longer. Limits and the rest of
  the rules: the documentation of `RecordFiles` ([modules/files/src/api.rs](../modules/files/src/api.rs)).

**Telling people** (`autoxide_notifications::api`, stable). Declare each kind in `start` with `Notifier::declare`, then call
`notify` from a job or an event receiver, never inside your write transaction. `Recipient::Holders` reaches everyone who
holds a permission at a unit; `Recipient::HoldersAcross` sends one message per person about several units
([NOTIFICATIONS](NOTIFICATIONS.md#one-message-about-several-units)). Take `dyn Notifier` as used-if-present (above). Tests
use `api::testing::FakeNotifier`, always available.

```rust
const WAITING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new("shop.orders_waiting", "Orders wait", "{waiting} orders wait for you.", "{waiting} orders wait"),
)
.server_only();
```

**Only verified accounts may do it** (publish a post, a comment). Ask the account module through the kernel, right
before the write; the phone number itself is never given:

```rust
// start:   let accounts = context.require::<dyn AccountVerification>()?;
let phone = accounts.phone(&tenant, principal.user_id()).await?;
if !phone.is_some_and(|phone| phone.owner_proved_vietnam_mobile()) {
    return Err(Error::forbidden("forum.phone_not_verified", "Verify a Vietnamese mobile number …"));
}
```

`None` is "not verified". `is_by_owner()` is false for a number an administrator set, `is_vietnam_mobile()` for any
other number. To react when an account stops being verified (hide its posts), subscribe to `auth.phone_removed`,
`auth.phone_verified` (the number was replaced, or set by an administrator) and `privacy::USER_DELETED`, and on each
**ask `phone(…)` again** for the account in the event's subject (`auth.user:<id>`). The payloads of the two phone events
carry the number: do not read, log or store it. In tests: `FakeAccountVerification`.

`accounts.identities(&tenant, user_id)` answers the same way by which methods the identity of the account was verified
(VNeID, card chip, papers…); a module that connects the identity provider records it with `dyn IdentityRecorder`. Both, with
examples: [verified identity](guides/identity-verification.md).

## Mail and links in mail

Take `context.require::<dyn Mailer>()` and `context.require::<SiteLinks>()` in `start` (register after `mail`; no feature
needed).

- **Send with the write it belongs to:** `mailer.send_in(&transaction, &tenant, mail)` in the transaction that inserts
  the row: rolled back, nothing is sent; committed, it is queued once. No job of your own. An
  attachment that cannot be read shows only after the commit (dead-letter queue), not to the caller, and mail with a
  private recipient is refused: use `send` for those. `mailer.send(&tenant, mail)`
  is for mail that follows from no write; never call it while holding a transaction.
- **Text:** a `MailTemplate` (English in code, translations in `locales/`). `Mail::dedupe_key("<module>.<kind>:<id>")`
  drops a repeat and comes back in the event `mail::DELIVERY_FAILED`, which never carries the address: use the id of
  your own row to find the recipient, and stop mailing it only when `hard` is `true`.
- **Mail that may no longer be wanted when it leaves the queue** (newsletter, reminder; it can wait for hours):
  `Mail::recheck()`, a dedupe key starting with your module's name, and in `start`
  `context.contribute::<dyn MailRecheck>(…)`. The mail module asks `still_wanted(&tenant, dedupe_key)` right before
  sending: read your own row with `read_latest()`, answer `false` when it is gone. Committing the refusal is all it takes;
  there is no mail to withdraw. A mail being handed to the mail server at that moment still goes.
- **Sending to many people:** `mailer.rate(&tenant)` gives the limits in force per minute and per hour (`None`: no limit).
  Hand over about that much at a time and read it again for each batch.
- **Link to a page of the tenant's site:** `SiteLinks::link` with a `TenantSetting::link`, asked for each mail: it checks
  the tenant's domain again and falls back to the server's page.
- **Link to the API itself** (one-click unsubscribe, RFC 8058): `PublicUrl::link`; the mailbox POSTs to it with no
  header, so the token must carry the tenant.
- **Token:** `random_token(32)`, store `sha256(raw)` with an expiry in the tenant's table, put `link_token(&tenant,
  &raw)` in the link. The endpoint is a `public` `POST` (mail scanners open every
  link with `GET`: the page of the link sends the `POST`), takes `OptionalTenant`, and in this order: `resolve_link_token` (a
  reason declared in `Manifest::cross_tenant`), look the hash up in the tenant returned through `read_latest()` (not
  expired, not used), `TenantDirectory::ensure_writable`, then an `UPDATE … WHERE used_at IS NULL` that must change one
  row. Every failure before `ensure_writable` gets one and the same error. Withdrawing consent must work in a read-only
  tenant too: skip `ensure_writable` there and
  [mark the route](#work-that-must-run-while-a-tenant-is-read-only).
  Example: `crates/kernel/tests/integration/tenant_link_tokens.rs`.

## Personal data

- Implement `PersonalData` (the user's data as JSON, no secrets) and contribute it: it appears in
  `GET /api/v1/auth/me/export`.
- Implement `PersonalData::people` too: the ids of the users whose data that handler deletes, one page (`page.read(find,
  column)` per table, `page.merge([…])`). The person's account may be in another tenant (staff of the parent tenant), whose
  deletion sends no event here: the nightly check of `privacy` finds them through this list
  ([PRIVACY](PRIVACY.md#people-whose-account-is-gone)). It erases only people whose account deletion is on record and counts in this
  tenant; an id without an account is not enough. List only ids known to be user accounts (never one a caller typed
  and nobody checked), and only while something is left to delete. Also through this list, staff find that the tenant holds data
  about someone without an account here, and can erase it when that person asks. Example: `modules/notes/src/service/privacy.rs`.
- Subscribe to `privacy::USER_DELETED` and delete the user's rows (`privacy::deleted_user(event)`); it may arrive
  twice.
- `Manifest::retention`: one `privacy::RetentionPolicy` per kind (`<module>.<kind>`, `DataCategory`,
  `Keep::Days(n)` / `UntilDeleted` / `Forever`, the setting that sets it; example: `modules/notes/src/lib.rs`). Check
  each period against the law.
- **Commands of AI agents that wait for a person** need nothing from the module: the kernel keeps what they contain 30
  days after the request expired, and exports and erases it by the email address, phone number or record id it names,
  and by the id of a deleted user. In a request your module raises (`unstable::approvals::raise`), `reference` is an id
  or a code, never a person; an email address or phone number in `summary` is masked when that person is erased.
- **People without an account** (a form sender, a newsletter reader, a guest buyer) have the same rights. A module that
  keeps an email address, a phone number or a record of such a person:
  - stores the normalized form, `Subject::Email(typed).normalized()?`, in an indexed column (tenant, then the value);
  - contributes `privacy::SubjectData`: `export` returns what it holds about the `Subject`, `erase` deletes it and may
    be called again. Staff export or erase a person through the `privacy` module, which calls every module with the
    normalized value ([PRIVACY](PRIVACY.md#people-without-an-account));
  - records and asks consent through `privacy::SubjectConsents` (`context.require::<dyn SubjectConsents>()`), and puts
    its `withdrawal_token` in every mail;
  - never writes the address or number to a log, an event or an error message. When `export` or `erase` fails, the
    caller gets `503 kernel.subject_data_failed` with the module's name, and the server log only the error code and the
    database's code: log the cause yourself, without the value (`forget` below).

  ```rust
  #[autoxide_kernel::async_trait]
  impl SubjectData for Submissions {
      async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
          let Subject::Email(email) = subject else { return Ok(Value::Null) };
          let rows = tenant.db().read_latest().find::<Submission>().filter(Submission::EMAIL.eq(email.clone())).all().await?;
          Ok(json!(rows.iter().map(|row| json!({"sent_at": row.created_at, "message": row.message})).collect::<Vec<_>>()))
      }

      async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
          let Subject::Email(email) = subject else { return Ok(()) };
          // The caller sees only this module's name: say in the log which step failed, never for whom.
          forget(tenant, email).await.inspect_err(|error| {
              tracing::error!(code = error.code(), step = "submissions", "submissions of a data subject not erased");
          })
      }
  }

  async fn forget(tenant: &TenantContext, email: &str) -> Result<(), Error> {
      let transaction = tenant.db().begin_write().await?;
      transaction.delete::<Submission>().filter(Submission::EMAIL.eq(email.to_owned())).exec().await?;
      transaction.commit().await
  }
  ```
- `Module::dormant`: a turned-off module still exports and deletes — register `context.personal_data`,
  `context.subject_data` and `context.on_user_deleted` built without the service (`modules/notes/src/lib.rs`), keep clean-up with
  `context.retention_job` (`modules/notifications/src/lib.rs`), delete what you keep outside the tenant's database
  with `context.before_tenant_erased`, and keep split / merge rules with `context.relocation_check`
  (`modules/webhooks/src/lib.rs`).
- Fields holding personal data: without `<module>.read_personal` (`principal.sees_personal(&…)`), the service masks them
  (`privacy::mask_email`, `mask_phone`, `mask_url`, `mask_text`), and the handler wraps the answer in
  `version::Masked` so the masked body gets its own `ETag`. A record that can be shared: read the source of the access with
  `Principal::access_on_many` and never mask for `RecordAccess::Share` (example: `modules/notes/src/personal.rs`). Record each unmasked read of sensitive data with
  `privacy::SensitiveReads::record` (`context.require::<SensitiveReads>()`).

## Money

- An `i64` count of the currency's minor unit plus an ISO 4217 code, stored as `<name>_minor` (`BIGINT`) and
  `<name>_currency`. Never float or database decimal. Checked arithmetic. `autoxide_kernel::currency::Currency`
  validates codes and decimals.
- Change a balance with one conditional update:
  `transaction.update::<Wallet>().adjust(Wallet::BALANCE_MINOR, -amount, Bounds::NON_NEGATIVE).filter(…).exec()`
  returns `0` when the balance is not enough.
- Read before write only with locks: `find::<R>().for_update()` in `begin_write()`, several rows ordered by id.
- `tenant.db().write_with_retry(move || async move { … })` retries deadlocks, serialization failures and a busy
  SQLite; the closure must be safe to run again (no mail, no network).
- Record the event in the same transaction. Never update or delete a transaction: reverse it with a new one.
  Accounting entries are append-only with a stable `reference`. The core keeps no ledger and never holds money.
- Templates a tenant writes go through `unstable::template::TemplateEngine` (`validate` on save, `render` to print).

## Plans: features and limits

A tenant's plan ([guide](guides/plans.md)) decides its modules, features and limits. The kernel enforces modules
itself (`403 module_not_enabled`, tools hidden, jobs wait; a suspended subscription answers `403 tenant_read_only`
to writes, [except what the law requires](#work-that-must-run-while-a-tenant-is-read-only)); a foundation module returns `true` from `Manifest::always_enabled`. Features and limits are declared in
`Manifest::features` / `Manifest::limits` and checked with `context.kernel::<EntitlementsHandle>()`
(`modules/notes`, limit `notes.notes`):

- Feature: `entitlements.require_feature(tenant.id(), &EXPORT).await?` (`403 feature_not_enabled`).
- Count or amount (`Limit::count`, `Limit::amount`): reserve **before** the write transaction (never inside: SQLite
  has one writer), then confirm or release:

  ```rust
  let reference = format!("shop.product:{id}");
  entitlements.reserve(tenant.id(), &PRODUCTS, 1, &reference).await?; // 403 limit_exceeded
  match self.insert(tenant, input, id).await {
      Ok(row) => { entitlements.confirm(tenant.id(), &PRODUCTS, &reference).await?; Ok(row) }
      Err(error) => { entitlements.release(tenant.id(), &PRODUCTS, &reference).await?; Err(error) }
  }
  ```

  Release when the record goes away. A hold that is never confirmed expires after 15 minutes; a daily job resets usage from the
  `UsageCounter` registered with `context.usage_counter`.
- Limit with parts (`.per("unit type")`): `reserve_part` after the shared hold; implement `UsageCounter::count_parts`.
- Metered (`Limit::metered`): `record_usage(tenant, &LIMIT, quantity, reference)`; over quota `429 quota_exhausted`.
- Feature flags (gradual rollout): `Manifest::flags` ([guide](guides/feature-flags.md)).

### Work that must run while a tenant is read-only

A tenant is read-only when an operator says so (`{"read_only": true}`) or when its plan is suspended. Some work must run
anyway because a person is entitled to it at any time. One mark, `allowed_while_read_only()`, lifts both kinds:

| Mark | Without it, in a module governed by plans |
| --- | --- |
| `Routes::allowed_while_read_only` | writes answer `403 tenant_read_only` (an operator's read-only blocks them in every module) |
| `JobRegistration::allowed_while_read_only` | the tenant's jobs wait until the plan is active again |
| `JobRegistration::allowed_outside_plan` (experimental) | the same, and also when the plan does not include the module: only for finishing the deletion of a person's data |
| `Subscription::allowed_while_read_only` | the event is skipped for good, not delivered later ([catching up](#events-missed-while-the-module-was-off)) |
| `Tool::allowed_while_read_only` | an MCP tool that writes answers `tenant_read_only`, like the route |

- Use it only for: withdrawing consent or unsubscribing, erasing or taking down on request (and the staff route, job or
  handler that finishes it), a link in a mail that confirms an address, a record or notice the law sets a deadline for
  (a data breach). Never for the module's ordinary work, nor because a customer asks to keep writing: read-only is how a tenant stops changing data. Say in a comment which duty it serves.
- Mark only the routes that do that and nothing else (`routes![take_down].allowed_while_read_only().merge(…)`). A route
  that also does ordinary work (give **or** withdraw) calls `TenantDirectory::ensure_writable` for the rest.
- A route that takes the tenant from a token does not call `ensure_writable`; still mark it, because the request may name
  the tenant too.
- Mark the subscriptions through which another module tells yours to stop: `privacy.consent_recorded`,
  `privacy.processing_restricted` ([PRIVACY.md](PRIVACY.md)). A plan without your module still skips them.
- No mark needed: `privacy::USER_DELETED` (always delivered to a subscription by that name, even when the plan does not
  include the module), `privacy::SubjectData` (called directly, whatever the plan), and cleanup schedules (jobs of the whole database, which no plan holds back).
- It lifts read-only alone: sign-in, permissions, limits, a suspended tenant and a module outside the plan still refuse.
- Mark a tool only when its REST endpoint is marked and it calls the same service with the same permission.

Examples: `modules/privacy/src/http/mod.rs`, `modules/notifications/src/unsubscribe.rs`.

## Offline sync

Declare a `SyncResource` in `Manifest::unstable(|u| u.sync_resources([…]))`, create its table with
`unstable::sync::create_table(plan, "<module>")` then `unstable::sync::create_record_index(plan, "<module>")`, and in every write transaction call
`sync.changed(&transaction, tenant, &RESOURCE, id, target)` / `sync.deleted(…)` (`SyncLog` handle). Serve
`GET <path>/changes` with `sync.changes(…)`; on a stale `If-Match` answer `version::changed_with(&view, updated_at)`.
Device batches go through `POST /api/v1/kernel/sync/batch` with no extra code. Example: `modules/notes`.

## Settings, jobs, operations

- **Settings**: `Setting` read in `configure`; prefix `AUTOXIDE_<NAME>_` in this repository, your own prefix
  (`ACME_…`) elsewhere. A setting without a sensible default (a signing key, the address of a site) gets none: the server
  then refuses to start until it is set. Commands that only print what the program declares (`openapi`, `mcp-manifest`,
  `events-manifest`, `graphql-schema`, and `cargo autoxide check` through them) read its `with_example(…)` instead, or a
  random text for a secret without one, so the example must be a value the setting accepts.
- **Jobs**: handlers with `context.job`, recurring ones in `Manifest::schedules` ([schedules](#schedules)), enqueue with
  `JobQueue`. Handlers are retried, so they must be safe to run twice.
- **Client configuration** (`context.client_config`, `ClientSection`): shown without sign-in at
  `GET /api/v1/kernel/client-config` — never a secret.
- **Doctor checks** (`context.check`): read-only probes for what an installer can get wrong (`modules/files/src/doctor.rs`).
- **Tasks** (`context.task`): operator jobs run with `autoxide task <module>.<task> name=value`
  (`modules/address/src/import.rs`).
- **Bulk import**: `Manifest::importers` + `context.import_handler` ([guide](guides/bulk-import.md)).
- **Bulk export** to a CSV file built in the background: `Manifest::exporters` + `context.export_handler`
  ([guide](guides/bulk-export.md)), with the filters it takes. The core checks them, runs the job, checks the person again, keeps, serves and deletes the file.
- **Work that runs later as a person** (a post scheduled for 8:00 tomorrow): store `principal.snapshot()`
  (`PrincipalSnapshot`, JSON) with the job; call `context.recheck()` in `start` and keep the `Recheck` in the job
  handler. When the job runs, `snapshot.recheck(&tenant, &recheck, Rights::Acting, &[&POSTS_PUBLISH])` returns the
  person as they may act now, or a 403 with code `permission_revoked`, `credential_revoked` (API key / OAuth grant
  revoked) or `actor_revoked` (account deleted or locked, sign-in session ended). Treat those three as final (do not
  retry). `Rights::Standing` is for a standing reach (a webhook) that must not stop out of a membership's hours.
- **Current time**: always `Timestamp::now()` — it is what tests move (see [Tests](#tests)).

### Schedules

```rust
.schedules([
    // Every hour, one job per database: `JobContext::tenant` is `None`.
    Schedule::new("shop.clean", CLEAN, Duration::from_secs(3600)),
    // Each day at midnight in Vietnam, one job for EACH tenant: `JobContext::tenant` is that tenant.
    Schedule::daily("shop.close_day", CLOSE_DAY, "00:00", "Asia/Ho_Chi_Minh")
        .for_each_tenant()
        .spread_over(Duration::from_secs(1800)), // optional: the runs start over half an hour, not all at once
])
```

- One job per turn (and tenant), however many servers run. `daily` has exactly one turn per local date, daylight saving
  time included.
- A turn missed while no server ran is made up for once, the latest only; a tenant's job of an earlier turn that never
  ran does not run any more. Write the job to do everything due by now
  ("close every day still open"), not one day's share. The first start with a new schedule also runs its current turn.
- `for_each_tenant` queues every active tenant created before the turn started; one created during a turn starts with the
  next. A tenant that is moving, in maintenance or being provisioned gets its job when it is active again, if the turn has
  not ended. A suspended tenant, or one whose plan lacks the module or is read-only, is skipped for the turn.
- Use `for_each_tenant` instead of a whole-database job that opens tenants one by one: no `CrossTenant` reason is needed,
  and one failing tenant is retried alone. Each turn leaves one finished job row per tenant for 7 days: prefer daily turns
  to frequent ones when tenants are many.
- Turning an existing whole-database schedule into one `for_each_tenant`: give it a new job kind (servers of the previous
  version still run beside the new ones during a rolling upgrade).
- On a split a waiting job stays with the source tenant, on a merge it goes to the receiving one; declare the kind in
  `Manifest::relocation` only to change that.

### Events missed while the module was off

A module that is off for a tenant (turned off on the server, not in the plan, held read-only by the plan) gets no events,
and they are not delivered later. A module that keeps a copy of other modules' state through events names a job that
compares its copy with the current state:

```rust
Manifest::new("engage", "…").after_missed_events(RECONCILE) // a kind registered with `context.job`
```

- Promised: if at least one event was not handed to the module, the job runs for that tenant once the module is on
  again, however long it was off. The changes behind the missed events are visible to it.
- Not promised: which events were missed or how many; the job works from the current state, read through the other modules'
  traits. New events arrive meanwhile as usual, so compare `occurred_at` as always.
- The kind is neither `allowed_while_read_only` nor a retention job of `dormant`: it would run while the module is off.
- The job has a `null` payload and `JobContext::tenant`. It may run when nothing relevant happened. After a plan includes
  the module again it starts within `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` (an hour by default).
- The first installation of a module is not a return: fill initial state with a `TenantSeed` or a task.
- The same kind can also be on a `for_each_tenant` schedule (a nightly check of the copy).

## What interfaces show

All optional: `Manifest::navigation` (menu, English labels translated through `text:` keys); `WorkSource` (work
inbox, keys `<source>:<record id>`; [below](#work-inbox)); `FinderSource` ([global search](#global-search)); `FigureSource`
([overview figures](#overview-figures)); `ConnectionProbe` + `ConnectionStatus::record`
for partner connections (`<module>.connection.<kind>.<field>` settings); `description` in `Manifest::new` (one English
sentence, shown in `/llms.txt` and the catalog).

### Global search

A `FinderSource` per record kind people look for, contributed in `start`; `GET /api/v1/kernel/find` and the MCP tool
`kernel.find_records` ask it. Examples: `modules/notes/src/find.rs` (units and shares, titles that are personal data),
`modules/files/src/find.rs` (own records, or everyone's with a second permission), `modules/auth/src/find.rs` (masking).

```rust
#[autoxide_kernel::async_trait]
impl FinderSource for Orders {
    fn kind(&self) -> &'static str { "shop.order" }
    fn permission(&self) -> Permission { ORDERS_READ.permission() }
    async fn find(&self, scope: &CallerScope<'_>, query: &SearchQuery) -> Result<Vec<Found>, Error> {
        let allowed = scope.filter(Order::ORG_ID, Some(Order::OWNER_ID))?;
        let read = scope.tenant().db().read();
        let found = read.find::<Order>().filter(allowed).filter(Order::CODE.starts_with_verbatim(&query.text));
        let rows = found.order_desc(Order::ID).limit(u64::from(query.limit)).all().await?;
        Ok(rows.into_iter().map(|row| Found::new(row.id, row.code)).collect())
    }
}
```

- `scope.filter(org, owner)` is the caller's permission **and** the units the request names. The kernel checked only that
  the caller holds the permission somewhere: a query without it shows one branch the records of the others. No owner
  column: `None::<Col<Order, Uuid>>`. Records that can be shared: `principal.scope_on(…)` and
  `scope.within(org)` (`modules/notes/src/find.rs`).
- A permission that is not a `ScopedPermission` belongs to records of the whole tenant: check in the source what the
  module's own list checks (`require_at_root`, masking).
- A match reveals the field searched: whoever sees it masked in the list must not find other people's records by it.
- `fields()` names the filters the source reads from `query.filters` (`status:open`). While the box filters by a field
  some kind has, a source without it is not asked. A value the source cannot read matches nothing.
- `SearchQuery::parse` and `CallerScope::new` build the arguments in a test.

### Overview figures

A few numbers a person wants first (work waiting, money due). One `FigureSource` each, contributed in `start`;
`GET /api/v1/kernel/figures` and the MCP tool `kernel.list_figures` list the ones the caller may see.

```rust
#[autoxide_kernel::async_trait]
impl FigureSource for OrdersToPack {
    fn figure(&self) -> Figure {
        Figure::count("shop.orders_to_pack", "Orders to pack", ORDERS_READ.permission())
    }
    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let allowed = scope.filter(Order::ORG_ID, Some(Order::OWNER_ID))?;
        let read = scope.tenant().db().read();
        let waiting = read.find::<Order>().filter(allowed).filter(Order::STATUS.eq("paid".to_owned()));
        Ok(FigureValue::Count(waiting.count().await?))
    }
}
// In `start`: context.contribute::<dyn FigureSource>(Arc::new(OrdersToPack))?;
```

- The id never changes. The label is translated by the key `text:<label>` (gate `i18n`).
- `Figure::money` returns `FigureValue::Money`: one total in minor units per currency.
- `scope.filter` as in global search. With a permission that is not a `ScopedPermission` the figure is a total of the
  whole tenant: only callers who hold the permission at the root unit get it, and not while a unit below is chosen.
- One query per figure, on an index: nothing is cached, and all figures of a request share
  `AUTOXIDE_SOURCE_TIMEOUT_MS` (at most half of it each). A failed or slow one is listed with `available: false`. Count
  what is naturally few (work waiting), not a whole table.
- No charts, time series or custom reports: those are the module's own routes. Work to pick up item by item is a
  `WorkSource`.
- Examples: `modules/notes/src/figures.rs` (units and shares), `modules/organizations/src/figures.rs` (units),
  `modules/privacy/src/figures.rs` (whole tenant). Test that a caller at one branch gets that branch's number and
  nothing about the others.

### Work inbox

`GET /api/v1/kernel/work` without `org_id` asks every source whose permission the caller holds in *some* unit, so
**the source filters rows itself**, in `count` and `items` alike: what the caller may see and what they asked about.

```rust
let mut rows = Cond::all().with(principal.scope(&REVIEW, Ticket::ORG_ID, None::<Col<Ticket, Uuid>>)?);
if target.org != root_of(tenant.id()) {
    rows = rows.with(OrgTree::subtree(tenant, &[target.org], Ticket::ORG_ID));
}
```

Example with a branch leak test: `crates/kernel/tests/integration/work_inbox_units.rs`.

### Search

The sample (`modules/notes`) stores `title_folded = fold(&title)` (`autoxide_kernel::search::fold`:
lowercase, no diacritics) with every title and filters its `q` box with
`Note::TITLE_FOLDED.contains_verbatim(&fold(q))`: a `LIKE '%…%'` where `%`, `_` and `\` in `q` match literally, case and
diacritics are ignored, and both databases give the same rows (the kernel never lowercases in SQL: SQLite folds only
ASCII, Postgres follows its locale). Adding such a column to a table with rows needs a migration
[data step](#data-steps) that fills it (example: `modules/auth/src/migration/m0012_user_name_search.rs`). The scan cannot use an index. That is fine for a small table, so keep it. For a table that can grow large, use full-text search instead (`autoxide_kernel::search`):
word search on an indexed key column, ranked, keyset pages, same rows on both databases. Measurements:
[BENCHMARKS.md](BENCHMARKS.md#list-full-text-search-searchtextsearch).

Full-text steps:

1. A `search_text` column, written in every insert and update with `word_key(&format!("{name} {code}"))`.
2. Migration: `create_text_index(plan, "<table>", "search_text")` after the table; `drop_text_index` in `down`.
3. `const SEARCH: TextSearch<Row> = TextSearch::new(Row::SEARCH_TEXT, Row::ID);` then
   `SEARCH.page(select, q.as_deref(), &page).await`.
4. A list the caller sorts by something else (price, date), a count or an export takes the same search as a condition:

   ```rust
   let read = tenant.db().read();
   let matching = SEARCH.matches(&read, q.as_deref()).await?;
   let select = read.find::<Row>().filter(Row::ACTIVE.eq(true)).filter(matching);
   select.page_by(Row::PRICE, |row| row.price, Row::ID, &page).await
   ```

   The rows are those of `page`, without its ranking. Pass the condition to `Find::filter`, alone or in `Cond::all()`,
   so that a rare word goes through the index; in `Cond::any()` or negated it still matches the right rows but SQLite
   checks each row. Keep the index of the sort column (`tenant_id`, column, `id`): a common word walks that one.

Every typed word must start a word of the row (`da lat` finds `Đà Lạt`); results are ranked in tiers then by id, so
pages stay keyset and `count=true` works. Searches never cross tenants. Describe these rules on `q` in OpenAPI.

## Translations

Every error `code` and mail template key has a Vietnamese text in `locales/vi.json`, returned from
`Manifest::translation`; the English text stays in the code. `Manifest::error_docs` links each code to a page
(`examples/external-module/bookmarks/ERRORS.md`).

## Tests

`TestDatabase::run(async |test| { … })` gives each test an empty database: SQLite, or PostgreSQL when
`TEST_DATABASE_URL=postgres://…`. `TestApp` builds the module as the binary does and calls it over REST and MCP:

```rust
let app = TestApp::builder(test)
    .setting("AUTOXIDE_NOTES_SOMETHING", "42")                  // like an environment variable
    .provide::<dyn Storage>(Arc::new(MemoryStorage::default())) // stand-in for another module
    .user("ada", 0xada, &["notes.read", "notes.write"])         // token "ada" → these permissions
    .module(crate::module())
    .build()
    .await
    .unwrap();
let answer = app.post("/api/v1/notes").token("ada").json(json!({"title": "Hi"})).send().await.unwrap();
assert_eq!(answer.status_code(), StatusCode::CREATED);   // `autoxide_testkit::http`: no `axum` / `http` needed
let client = app.mcp("ada").await.unwrap();              // a real MCP client
```

- Also: `app.database()`, `app.api::<dyn Trait>()`, `app.module_names()`, `app.control_plane_tables()`.
- Domains: `.domain(tenant, host)` / `.domain_on(tenant, host, org)` ([One site per unit](#one-site-per-unit)).
- Read-only plan: keep a `FakePlans`, pass it with `.plans(&plans)`, then `plans.set_read_only(tenant_id, true)`. Use a
  tenant declared with `.tenant(…)`: the platform tenant and `always_enabled` modules are never restricted by a plan.
  `plans.set_modules(tenant_id, &["shop"])` gives a tenant only those modules: test what yours does without the others.
- Events and jobs run only when the test asks: `app.deliver_events()` is one delivery round, `app.run_jobs()` one round
  of due jobs (schedules queued first), **at most one job per module** (and per database). To finish everything, call
  both until they return 0.
- Personal data: `app.personal_data_modules()` / `app.subject_data_modules()` name the modules that registered
  `PersonalData` / `SubjectData`. Assert yours is there, also with `.module_turned_off(…)`.
  `app.people_with_data(&tenant)` lists whom the modules say they hold data about (`PersonalData::people`): assert the
  person is listed once they leave data, and no longer after `auth.user_deleted` was delivered.
- Time: each test has its own clock, `test.clock()` / `app.clock()` (`TestClock`). `set(at)` stops it, `advance(d)`
  moves it; `Timestamp::now()` in services, handlers and jobs reads it, and `app.run_jobs()` runs a job once its
  `run_at` has passed by it. A schedule of the manifest is queued when the clock enters a new period of its `every`.
  Set a fixed instant first, so the test never compares against the real time. Other tests in the process are not
  affected. A rule about days or hours runs at every instant likely to break it: `TestDatabase::run_at(edge_instants(), …)`.
  To find tests that depend on the moment they run, run the suite as if the machine were at another instant (SQLite,
  needs libfaketime): `scripts/test-at.sh "2027-12-31 23:59:30" --workspace`. Also try a date ten years on: a birth
  date or an expiry written as a constant stops being true. Examples: `crates/testkit/tests/integration/module_probes.rs`,
  `crates/kernel/tests/integration/scheduled_work.rs`.
- **Statement count** (catch N+1): `let (answer, statements) = test.statements(work).await;` returns every SQL
  statement `work` itself ran through a `Database` opened from `test` (`test.connect()` or a `TestApp` built on it),
  reads and writes; `app.statements(work)` is the same log. Pin that a list page costs the same with few and with
  many rows (`modules/organizations/src/tests/statements.rs`).
- **Upgrade with data**: `TestDatabase::run_upgrade(module, released, seed, check)` migrates the module only up to
  `released` (the migration names a database of your last release records in `<module>_migrations`, kernel `h…`
  steps included), runs `seed` to write rows in that shape, applies the newer migrations and runs `check`, reverts
  them like `autoxide rollback --to` (the schema must be exactly the released one again), applies them again and
  runs `check` once more. Example: `modules/organizations/src/tests/upgrade.rs`.
- Work that runs later as a person: `.publish_users()` on the builder, then `app.users()` demotes (`set`), removes
  (`remove`), revokes an API key (`revoke`) or signs out (`sign_in` before the request, `end_session` after), and
  `PrincipalSnapshot::recheck` must refuse the work (`crates/testkit/tests/integration/sessions.rs`).
- Fakes: `FakeTenantSettings`, `FakeMailer`, `FakeAccountVerification`; of experimental contracts, behind the test kit's `unstable` feature:
  `FakeProviderServer`, `MemoryStorage`, `MemoryIdempotencyStore`; `autoxide_notifications::api::testing::FakeNotifier`
  behind that crate's `testing` feature (dev-dependency only), and `autoxide_address::api::testing::FakeAdministrativeUnits`.
- Every module has: REST and MCP give the same result, permissions refused, a concurrency test for anything written
  concurrently (unique values, single-use tokens, counters), a tenant leak test, the table-rule tests. Examples:
  `modules/notes/src/tests.rs`, `examples/external-module/bookmarks/src/tests.rs`.

## A module in this repository

Foundation modules only (the list in `crates/app/src/modules.rs` is closed). Register a generated module:

1. root `Cargo.toml`, `[workspace.dependencies]`:
   `autoxide-<name> = { path = "modules/<name>", version = "=<workspace version>" }`;
2. `crates/app/Cargo.toml`: `autoxide-<name>.workspace = true`;
3. `crates/app/src/modules.rs`, in `all()`: `Box::new(autoxide_<name>::module())`, after the modules it requires.

Dependencies are `<library>.workspace = true`, with `license.workspace = true` and `[lints] workspace = true`. Done
means `./gate.sh --quick` green before each commit and the full `./gate.sh` (both databases) before a release
([`AGENTS.md`](../AGENTS.md)).

## A module in its own repository

`cargo autoxide new <module>` writes a workspace with the module, a server, `check.sh`, CI, a README and `AGENTS.md`
for AI agents; [`examples/external-module`](../examples/external-module) is its source. Options: `--entity <name>`
(when the singular is not the name without its final `s`), `--dir`, `--db postgres` (for `.env.example`),
`--core-path <checkout>` (a local Autoxide instead of the tag; the way to build on a version that has no release yet:
[Getting started](GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new)).

- **Dependencies**: `autoxide`, `autoxide-kernel` and `autoxide-testkit` from git, **all at the same tag** (two tags
  give two kernels whose types do not match). The core crates are in no package registry.
- **`Cargo.lock`**: a git dependency does not bring the core's lock, so `cargo autoxide new` downloads the `Cargo.lock` of
  the same tag from GitHub (with `curl`; `--core-path` copies the checkout's) and runs `cargo update --workspace`
  (needs the network). That keeps the library versions the release was tested with and adds your crates. Commit it.
  When the download fails the command warns and cargo resolves the versions fresh: copy the tag's `Cargo.lock` and run
  `cargo update --workspace` yourself. Without a committed lock `--locked` checks stop with `[cargo-lock]`.
- **Copy** the example's lints, profile, `clippy.toml` and `.cargo/config.toml` (bundled SQLite with
  `SQLITE_ENABLE_QPSG`, without which `autoxide doctor` warns of about twice the CPU per request; AWS-LC, the TLS crypto
  library, built from its bundled source; `RUST_MIN_STACK`, without which a longer test overflows its stack).
- `[package.metadata.autoxide] module = "<name>"` in the module's `Cargo.toml` lets `#[derive(Record)]` check table
  names. Pick a name no official module has; use your own settings prefix.
- **Server** (`server/src/main.rs`):

  ```rust
  fn main() -> std::process::ExitCode {
      autoxide::Autoxide::new()
          .name("acme")
          .version(env!("CARGO_PKG_VERSION"))
          .module(acme_bookmarks::module)
          .run()
  }
  ```

  Every official module plus yours, which start after the official ones in the order added. `AUTOXIDE_MODULES`
  chooses which run ([MODULES.md](MODULES.md)); `acme modules` lists them.
- **Run**: `acme migrate up`, then `acme serve` (`AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` / `…_PASSWORD` create the first
  administrator, who holds your permissions too). SQLite under `./data` by default; `DATABASE_URL=postgres://…` for
  PostgreSQL. `acme config`, `acme doctor`, `acme openapi`, `acme mcp-manifest` as for the official binary.
- **Build time**: the first `./check.sh` compiles the core twice (tests and server) — about 10–15 minutes on 4 cores,
  `target/` about 4 GB; later builds take seconds. Keep `target/` (CI caches it with `Swatinem/rust-cache`).
- **Checks**: `cargo autoxide check [<dir>]` runs the source rules ([which ones](#rules-cargo-autoxide-check-runs)),
  builds each module alone (rule `compile-alone`), and builds the server to compare its REST operations with its MCP tools
  (rule `mcp-parity`; the build is the one `cargo build` makes); `--no-build` runs the source rules only. `./check.sh` runs it with format, lints and tests on SQLite,
  and on PostgreSQL when `POSTGRES_URL` is set. Install the command from the tag you build on. The generated CI
  installs it and sets `REQUIRE_AUTOXIDE_CHECK=1`, so a CI run without the rules fails instead of skipping them.
- **Deploying**: [below](#deploying-a-server-with-your-module).
- **Upgrading**: [Moving your module to a newer Autoxide](guides/upgrading-modules.md).

### Rules `cargo autoxide check` runs

`cargo autoxide check` and `cargo xtask check` share one implementation (the `autoxide-cli` library), so a rule that
applies to a module has one copy. The rules read the source of the module crate (not the whole core repository), and
`mcp-parity` the documents of your server, so they run in your repository with no checkout of the core.

| Runs in `cargo autoxide check` | What it stops |
| --- | --- |
| `module-surface`, `api-self-contained`, `module-routes`, `handler-database` | More than `pub mod api;` and `pub fn module()` public; `api` reaching into the crate; a route without OpenAPI; a handler or tool touching the database |
| `module-name` | A table prefix (from the crate name or `[package.metadata.autoxide] module`) different from `Manifest::new("…")` |
| `entity-tenant`, `tenant-scope`, `tenant-context`, `raw-database`, `raw-sql` | A customer table without `tenant_id`; a query not filtered by tenant; `TenantContext::database()`; hand-written SQL without `// raw-sql: <measured reason>` on the line or right above it (migrations excluded) |
| `wrapped-libraries`, `wrapped-paths`, `raw-statement`, `record-registered`, `migration-legacy` | `sea-orm`, `sqlx`, `axum`… declared or called past the kernel layer; the removed migration API; a `#[derive(Record)]` missing from `Manifest::records()` |
| `program-name` | A command written as `` `autoxide …` `` in a message or translation: write `{program} …` in an error or `locales/vi.json` (filled with the program's name), or build it with `autoxide_kernel::program::command("…")` |
| `dependency`, `host-tier`, `private-paths`, `unstable-feature` | A dependency a module must not have; kernel features meant for the test kit or the server; `autoxide_kernel::__private`; `autoxide_kernel::unstable` used without the `unstable` feature |
| `i18n`, `i18n-field`, `error-code-prefix` | An error `code` without the module prefix or without its `locales/vi.json` text |
| `permission-prefix`, `mcp-principal`, `permission-first`, `scoped-check` | A permission not named `<module>.<action>`; a scoped tool that does not pass the principal to the service; a list handler that reads the page parameters before checking the permission; a unit-level permission checked only as "held somewhere" |
| `mcp-parity` | A REST operation without an MCP tool for the same job; a tool and its operation that accept different permissions; a tool without `version` where the operation takes `If-Match` ([below](#rest-and-mcp-side-by-side)) |
| `env-access`, `lint-allow`, `metric-labels`, `address-key`, `file-length` | `std::env::var`; `#[allow(…)]` of a workspace lint; a metric labelled by tenant or person; a throttle key built from a raw IP address; a `.rs` file over 1200 lines |
| `compile-alone`, `cargo-lock` | A module that does not build on its own (feature leaks from the test kit or server); a `Cargo.lock` that does not fit your workspace |

#### REST and MCP side by side

`mcp-parity` builds the server of the workspace (the package with a binary that depends on `autoxide`), runs its `openapi` and
`mcp-manifest` commands in an empty directory with no settings, and compares the operations and tools of each module. It
prints for which modules it compared them, and says so when it could not (no server, or a module `main.rs` does not register).
Two optional files next to the module's `Cargo.toml`, one entry per line:

```text
# mcp-parity-pairs.txt: a tool whose name differs from the operation (`<module>_<name>` and `<module>.<name>` match by themselves)
bookmarks.rename PATCH /api/v1/bookmarks/{id}
```

```text
# mcp-parity-allow.txt: deliberate gaps, each with its reason
rest-only DELETE /api/v1/bookmarks/{id} # only a person deletes
permission bookmarks.rename # why the tool accepts other permissions than REST
```

Rules that do **not** apply to a module in its own repository:

| Rule | Why it does not apply |
| --- | --- |
| `layout`, `license`, `lints`, `test-binary`, `module-import` | Conventions of the core workspace (crate folders, shared license and lints, one test program) or knowledge of the other modules. Your copy of the example already carries the lints; `module-import` is replaced by the compiler, which refuses the private parts of another module |
| `unwrap` / `expect` / `panic!` / `unsafe` | Enforced by the lints, not by a text rule: the example's `[workspace.lints]` denies `clippy::unwrap_used`, `expect_used`, `panic` and forbids `unsafe`, and `check.sh` runs `cargo clippy -- -D warnings` |
| Table ownership, foreign keys, indexes, tenant leaks | Read from the database, so the test kit checks them (`schema_ownership_violations`, `schema_tenancy_violations`, `relocation_violations`, `leak_check`): keep those tests |
| Route prefix | Structural: `StartContext::routes` mounts every route of the module under `/api/v1/<module>`, so there is no way to register one outside it |
| `testing-feature` | Covered by `host-tier` for a module outside the repository |
| `exhaustive`, `deprecated-note`, `stable-*`, `api-*`, `mcp-tool-contract`, `mcp-approval`, `mcp-page-count`, `arazzo`, `event-payload`, `setting-tier`, `cross-tenant` | The compatibility promises, generated catalogs and audit lists of the core's own API; your module's contract and versioning are yours |
| `migration-safety` | Compares migrations with the list of released migrations of the core (`crates/app/migration-releases.json`) |
| `doc-language`, `docs-*`, `doc-links`, `conflict-markers`, `changelog-fragment` | Language and documentation policy of the core repository |
| `toolchain`, `feature-set`, `osv-ignores`, `single-copy`, `generated-file`, `rust-free-paths`, `rust-readers`, `site-links`, `deploy-metrics` | Release, supply-chain and generated files of the core repository |

## Deploying a server with your module

The server of your repository (`server/`, binary `acme`) is the official Autoxide program plus your modules, so it is
deployed like the official one ([DEPLOY.md](DEPLOY.md), [OPERATIONS.md](OPERATIONS.md)) with your binary and image
name. What differs:

1. **Build** (needs a C compiler; SQLite is bundled): `cargo build --release --locked -p acme-server` makes
   `target/release/acme`. `--locked` needs the `Cargo.lock` you committed. Keep `.cargo/config.toml` (SQLite
   `QPSG`, `acme doctor` warns without it; AWS-LC from its bundled source). `[profile.release]` of the example turns on `overflow-checks`, which the
   core's own binary also uses: an `i64` overflow becomes a logged panic instead of wrong data.
2. **Image**: `cargo autoxide new` writes a `Dockerfile` and `.dockerignore`. `docker build -t acme .` builds the
   binary in the pinned Rust image and copies it to a distroless image that runs as user `10001` with no shell;
   data lives in the volume `/var/lib/acme/data`. It is the Dockerfile of the core without the build cache layer and
   the licence report; keep the `rust-toolchain.toml` version and the `FROM rust:` tag the same.

   ```bash
   docker build -t acme .
   docker run --rm -v acme-data:/var/lib/acme/data acme migrate up
   docker run -d --name acme --restart unless-stopped --env-file acme.env \
     -v acme-data:/var/lib/acme/data -p 127.0.0.1:8080:8080 acme
   ```

3. **Settings** are the environment variables of the core, listed by `acme config` (`acme config --env-example`
   writes them with their defaults), plus the ones your modules declare. Set at least `DATABASE_URL`
   (`postgres://…` for PostgreSQL; the default is the SQLite file `data/autoxide.sqlite`),
   `AUTOXIDE_HTTP_PUBLIC_URL`, `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_AUTH_TOKEN_SECRET`
   ([Secrets](DEPLOY.md#secrets): keep them out of git; `<NAME>_FILE` reads one from a file). The image already sets
   `AUTOXIDE_HTTP_ADDRESS=0.0.0.0:8080` and `AUTOXIDE_LOG_FORMAT=json`. `acme doctor` says what is wrong.
4. **Migrations**: the tables of your module migrate with the ones of the core, by the same command. `acme serve` does
   not migrate on its own (error `kernel.migrations_pending`): run `acme migrate up` before it, once per
   deployment; on a single server `AUTOXIDE_MIGRATE_ON_START=true` does it at start, and
   `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` / `…_PASSWORD` create the first administrator. To move to a new tag of the core,
   change the three `autoxide*` lines of `Cargo.toml`, rebuild the image, and run `acme upgrade` (it backs up, migrates
   and checks) with the new binary before the new servers start
   ([Upgrading](guides/upgrading-modules.md)).
5. **Everything else** is the same as for the official binary: reverse proxy and TLS (DEPLOY.md A.4), backups
   (`acme backup`, `acme restore`), health (`acme healthcheck`, `/health/ready`), metrics and tenants. Read `acme`
   where those pages say `autoxide`, and `/var/lib/acme` for `/var/lib/autoxide`; the program's own messages (errors,
   `doctor` hints, CLI output) already name `acme`.

## Stability of the module contract

A module builds on the **module contract**: the part of `autoxide-kernel` and `autoxide-testkit` listed in
[COMPATIBILITY.md](COMPATIBILITY.md#rust-api-for-modules), `autoxide::Autoxide`, `autoxide_files::api` for a
module that reads uploaded files, attaches files to its records or shows public files, `autoxide_notifications::api`
for one that notifies people, and `autoxide_address::api` for one that takes addresses (depend on `autoxide-files`,
`autoxide-notifications`, `autoxide-address` from git at the same tag; their own code
turns on the kernel feature `unstable` for the whole build, yours still does not need it and must not use it). Other public kernel items and the Rust `api` of other modules are not part of it. The policy (breaks while `0.x`, SemVer from `1.x`, `#[non_exhaustive]`
types, deprecation) is in [COMPATIBILITY.md](COMPATIBILITY.md).

| Libraries | A module… |
| --- | --- |
| Vocabulary: `serde`, `serde_json` 1, `uuid` 1 (v7), `tokio` 1, `tracing` 0.1, `futures-core`, `bytes` 1 | declares them, at the core's major versions |
| Behind a kernel layer: `sea-orm`, `sea-query`, `sqlx` → `autoxide_kernel::db`, `migration`; `axum`, `axum-core`, `http`, `matchit`, `tower`, `utoipa`, `utoipa-axum`, `validator` → `autoxide_kernel::http`; `jiff` → `autoxide_kernel::time`; `async-trait` → `autoxide_kernel::async_trait` | does **not** declare them (rule `wrapped-libraries`; list in `crates/cli/wrapped-libraries.txt`); `tower` only in `[dev-dependencies]` |

Any other library (`reqwest`, `image`…) is the module's own; keep its types out of `api`. A new major of a wrapped
library changes the kernel, not your module.

### Experimental parts of the sample

`modules/notes` code sticks to the stable contract except for these advanced features, which it shows on purpose. They
come from `autoxide_kernel::unstable::…`, so the crate turns on the kernel feature `unstable`; each may change in a minor
release. A module without them needs no `unstable` feature in `[dependencies]`.

| Feature | Unstable items | Where in `notes` |
| --- | --- | --- |
| [Offline sync](#offline-sync) | `unstable::sync` (`SyncResource`, `SyncLog`, `SyncChange`, `ChangesQuery`, `create_table`, `drop_table`), `Manifest::unstable(…).sync_resources` | `service.rs`, `http.rs`, `lib.rs`, `migration/m0001_create_note.rs` |
| Sharing a record with people and groups | `unstable::access` (`Shares`, `ShareTarget`, `ShareKind`, `ShareRelation`) | `permissions.rs`, `service.rs` |
| [Plans: limits](#plans-features-and-limits) | `unstable::entitlement` (`Limit`, `EntitlementsHandle`, `UsageCounter`) | `service.rs` |
| Feature flags | `unstable::flags` (`Flag`, `FeatureFlags`) | `service.rs` |
| [Content a scanner may read](guides/content-scanning.md) | `unstable::content` (`ContentKind`, `ContentField`, `ContentSource`), `Manifest::unstable(…).content` | `content.rs`, `lib.rs` |

Its tests reach further into the experimental tier than a module's tests need to: `unstable::tenancy::DEFAULT_TENANT`,
`unstable::db::SqlQueries` (reading tables directly), `unstable::migration::Migrator`, `unstable::http::lint`,
`unstable::access::{StepUp, PermissionCatalog}`, and the test kit's `unstable` feature (`MemoryIdempotencyStore`). The
module in `examples/external-module/bookmarks` tests with the stable contract only.

## What every module covers

A module is finished when it covers each row, or its docs say why it does not need one.

| Area | Covered when | Extension point |
| --- | --- | --- |
| MCP | What REST can do has a tool with the same permission and service | [MCP tools](#mcp-tools) |
| AI | Each field a user fills in is declared: may go to an outside AI service, read on this server only, or never read and why | [content scanning](guides/content-scanning.md) (experimental) |
| Notifications | Important automatic changes, and work waiting for someone, reach the people allowed to act | the `notifications` module |
| Files | Main records can be imported from a file and exported again, within the caller's permissions | [bulk import](guides/bulk-import.md), [bulk export](guides/bulk-export.md) |
| Global search | Records people look for are found, within the caller's permissions | [`FinderSource`](#global-search) |
| Overview | A few key figures, limited to the caller's permissions and units | [`FigureSource`](#overview-figures) |

The core calls no AI provider: a module outside this repository does the scanning. Covering AI is part of building a
module; turning it on is each tenant's choice. While it is off, everything else in the module works. Once a tenant turns
it on with its own provider account, it works at once, existing records included, with no further development. Test both
states, and a provider failure, which must not break the main operation.

## Checklist

- [ ] [Six areas](#what-every-module-covers) covered, or the reason written down
- [ ] Only `pub mod api` and `pub fn module`; registered once
- [ ] Tables `<module>_…`, UUIDv7 ids, `tenant_id` first in every key and index, indexes for lists and lookups,
      migrations with `down`; event and job tables from `helper_tables`
- [ ] Every handler and tool requires a declared permission; units: `ScopedPermission`, `principal.scope`,
      `require_write_at` in the transaction
- [ ] Logic only in the service; each write records its event in the same transaction
- [ ] Every route documented (summary, permission, every response); MCP tools for what agents should do
- [ ] Error codes prefixed and translated
- [ ] Personal data exported, deleted on `USER_DELETED`, also when dormant; data about people without an account through
      `SubjectData`
- [ ] Money as integer minor units + currency; balances with `adjust`, locks in id order
- [ ] Limits reserved before the write, confirmed or released after
- [ ] Input size and per-request cost bounded ([Input size and cost](#input-size-and-cost))
- [ ] Every tenant-level table in `Manifest::relocation` ([Splitting and merging tenants](#splitting-and-merging-tenants))
- [ ] Tests on both databases: concurrency, tenant leak, branch leak, table rules, split and merge
- [ ] Generated files current (`cargo xtask regen`) and checks green
