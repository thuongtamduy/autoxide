# Compatibility policy

**English** · [Tiếng Việt](COMPATIBILITY.vi.md)

This page says what you can rely on when you upgrade Autoxide, and what may change. It applies from
version **1.0.0**. Before 1.0 (`0.x`) a minor release (`0.18` → `0.19`) may break any of the
contracts below, the HTTP API included; every break is listed under **Changed** or **Removed** in
[`CHANGELOG.md`](../CHANGELOG.md) with what to do instead. From 1.0.0 the rules below apply in
full: nothing in `/api/v1` breaks.

Autoxide uses [Semantic Versioning](https://semver.org): one version number for the server, the
Rust crates and the TypeScript SDK.

| Release        | Example         | May contain                                                         |
| -------------- | --------------- | ------------------------------------------------------------------- |
| Patch          | `1.4.0 → 1.4.1` | Bug and security fixes. No new features, no new settings to set.    |
| Minor          | `1.4.1 → 1.5.0` | New features, new endpoints, new settings, deprecations. No breaks. |
| Major          | `1.9.3 → 2.0.0` | Breaking changes, each one listed with what to do instead.          |

A "break" is any change after which a client, an installation or a module that followed the
documentation stops working without being changed.

## At a glance

The promise is deliberately narrow: what programs and installations talk to from the outside, plus a
small Rust API for writing modules. Everything else may change in a minor release.

| Tier | What | Promise |
| ---- | ---- | ------- |
| **Stable** | Of the core and the official modules: the REST API `/api/v1` and `docs/openapi.json` (with its extensions and the SDKs generated from it), error codes, MCP tools, events and webhooks, the command line (`docs/cli.json`), backup and export files, migrations that never break a running installation, the [stable settings](#configuration), and the [stable Rust API for modules](#rust-api-for-modules) | Semantic Versioning from 1.0: breaks only in a major release |
| **Experimental** | Experimental modules (the business modules such as catalog, orders, tax or bookings, and the five provider connectors; see [`docs/MODULES.md`](MODULES.md)), operations, tools and events marked experimental, GraphQL | May change in a minor release; every change is in the changelog |
| **Unstable** | The rest of the kernel and test kit (`autoxide_kernel::unstable::…`), the Rust `api` of every module, advanced settings | May change in a minor release; changes that users can see are in the changelog |
| **Internal** | The `autoxide-host` crate, database tables, log lines, text for people | No promise |

## What is a stable contract

Everything in this section belongs to the **core** and **official** modules
([`docs/MODULES.md`](MODULES.md)). Experimental modules are excluded (see
[What is not covered](#what-is-not-covered)).

### REST API and OpenAPI

The contract is `docs/openapi.json`, served at `/api/v1/openapi.json`.

- Within `/api/v1` nothing breaks, in any release: no endpoint is removed or renamed, no required
  input is added, no response field is removed or changes type, no status code changes meaning.
- A change that would break clients is made as a **new endpoint**. The old one keeps working
  exactly as before and is declared deprecated (`Manifest::deprecations`): the OpenAPI document marks
  it `deprecated`, and its responses carry the `Deprecation`, `Sunset` and `Link` headers
  (RFC 9745, RFC 8594) pointing to the replacement.
- A deprecated endpoint is removed only after its **sunset date**, which is at least **six months**
  after the release that deprecated it and never in a patch release.
- Minor releases may **add**: endpoints, optional request fields, query parameters, response fields,
  headers, and new values in enums of responses. Clients must ignore response fields they do not
  know and treat an unknown enum value as "other".
- A new `/api/v2` would only appear in a major release, and `/api/v1` would keep running alongside it
  for at least one more major release.
- `cargo xtask api-diff` checks every change against the last release in the gate, and fails on a
  break. Before 1.0 it only reports breaks (log, CI job summary); it fails again by itself once the
  workspace version reaches `1.0.0`.

### Error codes

The `code` field of an error (`notes.title_taken`, `validation_failed`…) is a contract for programs.

- A code is never renamed, and never reused with another meaning.
- A request that failed with a given code fails with the same code after a minor release.
- New codes may be added in a minor release, for new failures. Clients must handle codes they do
  not know as the HTTP status says.
- The `message` text, its translations and `errors[].detail` are for people and may change in any
  release.

### Configuration

The **stable settings** below: their names, meaning and default values. They are what an installation
needs (database, secrets, HTTP behind a proxy, mail, files, backups, logs and traces, tenancy, sign-in,
AI), and they are the ones the [deployment guide](DEPLOY.md) describes.

| Group | Stable settings |
| ----- | --------------- |
| Database | `DATABASE_URL`, `DATABASE_READ_URL`, `AUTOXIDE_DATABASE_READ_CONNECTIONS`, `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` |
| Secrets | `AUTOXIDE_SECRET_KEY`, `AUTOXIDE_SECRET_KEY_PREVIOUS`, `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`, `AUTOXIDE_KEY_STORE` |
| Process | `AUTOXIDE_MODULES`, `AUTOXIDE_PROCESS_ROLE`, `AUTOXIDE_MIGRATE_ON_START`, `AUTOXIDE_STARTUP_TASKS`, `AUTOXIDE_JOBS_CONCURRENCY`, `AUTOXIDE_UPDATE_CHECK` |
| First administrator | `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_FILE` |
| HTTP | `AUTOXIDE_HTTP_ADDRESS`, `AUTOXIDE_HTTP_PUBLIC_URL`, `AUTOXIDE_HTTP_CORS_ORIGINS`, `AUTOXIDE_HTTP_TRUSTED_PROXIES`, `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, `AUTOXIDE_HTTP_API_DOCS`, `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`, `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`, `AUTOXIDE_HTTP_METRICS`, `AUTOXIDE_HTTP_METRICS_ADDRESS`, `AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, `AUTOXIDE_HTTP_RATE_LIMIT_BURST`, `AUTOXIDE_HTTP_RATE_LIMIT_STORE` |
| Logs and traces | `AUTOXIDE_LOG_LEVEL`, `AUTOXIDE_LOG_FORMAT`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` |
| Mail | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` |
| Files | `AUTOXIDE_FILES_DIR`, `AUTOXIDE_FILES_S3_BUCKET`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, `AWS_ENDPOINT_URL` |
| Backups | `AUTOXIDE_BACKUP_INTERVAL_HOURS`, `AUTOXIDE_BACKUP_KEEP`, `AUTOXIDE_BACKUP_INCLUDE_FILES` |
| Tenancy | `AUTOXIDE_TENANCY_MODE`, `AUTOXIDE_TENANCY_SQLITE_DIR` |
| Sign-in | `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`, `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`, `AUTOXIDE_AUTH_SELF_REGISTRATION`, `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL`, `AUTOXIDE_AUTH_INVITATION_URL`, `AUTOXIDE_AUTH_TOTP_ISSUER`, `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` |
| AI | `AUTOXIDE_AI_PROVIDER`, `AUTOXIDE_AI_API_KEY` |

Every other variable in `.env.example` is an **advanced** setting: tuning limits and timeouts, optional
features, the settings of each module. Advanced settings may be renamed, removed or get another default
in a minor release; every such change is in the changelog, and a rename keeps the old name working with
a warning when that is cheap. Moving a setting to the stable list is a recorded decision and is in the
changelog.

For the stable settings:

- A setting is never removed or renamed in a minor release. When a name has to change, the new name
  is added and the **old name keeps working**, with a warning in the startup log that names the new
  one, for at least one minor release and at least six months; it goes away only in a major release.
  `autoxide config` and `autoxide doctor` show the same warning, and `.env.example` lists the old
  name next to the new one. When both names are set, the new name wins (and a different value under
  the old name is reported). Warnings never print the value.
- A default value that changes behaviour (for example a stricter limit) changes only in a major
  release, unless it fixes a security problem; then the changelog says so under **Security**.
- New settings always have a default, so an existing `.env` keeps working.
- The same rules apply to `AUTOXIDE_MODULES`: a module never moves from official to experimental
  (which would turn it off by default) within a major version.

### Database and migrations

- A newer release always reads the data of an older one: start the new binary (or run
  `autoxide migrate up`) and migrations bring the database forward. Upgrading from **any 1.x** to
  any later 1.x works directly, without stopping at each minor release. The CI tests this upgrade
  from the previous release on both SQLite and PostgreSQL.
- A migration that was released is never edited; changes come as new migrations.
- Every migration has a `down` step, so you can go back to the previous release: with the **new**
  binary, run `autoxide migrate down <module> --steps <n>` for each migration it added (the changelog
  and `autoxide migrate status` show which), then start the old binary. Take a backup first; going down may drop data that only the new release stores.
- SQLite and PostgreSQL are both supported in every release. Support for a PostgreSQL major version
  that its upstream project no longer maintains may end in a minor release, announced in the
  changelog one minor release ahead.
- The tables themselves are **not** a contract: they belong to their module and may change shape in
  any release. Read and write data through the API, not with SQL.

### MCP tools

The tool list (`docs/mcp-tools.json`, served by the MCP endpoint) follows the REST rules: a tool keeps
its name, accepts every input it accepted and returns every field it returned. A tool that has to
change is replaced by a new tool and deprecated with a sunset date (`Deprecation::tool`), at least six
months ahead. A tool never needs a broader permission than before.

### Events and webhooks

The contract is `docs/events.json`, printed by `autoxide events-manifest` and generated from what the modules
declare (`Manifest::events`): every event's name, the module that publishes it, its scope (`unit`: the payload
states `org_id`; `tenant`: it does not), the permission needed to receive it, whether its module is experimental,
its deprecation, and the JSON Schema of its payload (`payload`, the `data.payload` of a webhook). Modules listen to events by name, and webhooks send the name in the `type` field.

- An event keeps its name and its scope. Its payload may gain **optional** fields in a minor release, but never
  loses or retypes one, never makes one optional, and never gains a required one (events recorded before an
  upgrade are still delivered after it, without the new field). Receivers must ignore fields they do not know.
- An event that has to change (another name, a field removed or retyped, another scope) is published under a
  **new name** with a version suffix (`orders.order_placed_v2`), next to the old one. The old event is declared
  deprecated in the module (`EventInfo::deprecated(since, successor)`) and keeps being published, with the same
  payload, until the next major release. `docs/events.json` and `GET /api/v1/webhooks/events` show the deprecation
  and the successor; subscribe to the successor.
- The webhook request itself (the `webhooks` section of `docs/openapi.json`: the signed body with `type`,
  `timestamp`, `sandbox`, `data`, and the `webhook-*` headers) follows the rules of a response: fields and headers
  may be added, never removed, made optional or retyped.
- `cargo xtask api-diff` compares `docs/events.json` and the `webhooks` section with the last release: a removed
  event (deprecated or not), a changed scope, a payload change against the rule above, a removed payload schema, a
  removed or retyped field of the webhook body, or a removed header is a break. Before 1.0 it only reports; from 1.0
  a break fails the gate.
- Every event of the kernel and of core and official modules has a payload schema. An event of an experimental
  module may still have `payload: null` (no contract for its fields), and changes to an experimental event's payload
  are only warnings.

### OpenAPI extensions

Besides the schemas, programs rely on these extensions of an operation in `docs/openapi.json`, and `api-diff` checks
them like the rest of the operation:

| Extension | Meaning | Break |
| --------- | ------- | ----- |
| `x-public: true` | Callable without signing in | Removing it |
| `x-buyers: true` | Callable by a signed-in buyer | Removing it |
| `x-approval` | An AI agent's call waits for a person's approval | Adding it |
| `x-idempotency: "required"` | The `Idempotency-Key` header is required | Adding it |
| `x-stability: "experimental"` | Not covered by this policy | Adding it to a stable operation |
| `x-permissions` | The permissions that allow the call | Any change is reported for review |
| `x-sunset` | The sunset date of a deprecated operation | — |

`x-autoxide-filters` and `x-autoxide-list` repeat the query parameters (checked as parameters); `x-data-class` and
`x-autoxide-untrusted` label data for people and agents and are not a contract. Changes to an experimental
operation, tool or event are reported as warnings only.

### Command line

The contract is `docs/cli.json`, printed by `autoxide cli-manifest` and generated from the command
definitions themselves: every command and subcommand, every option and positional argument (its name,
short form, aliases, position, whether it is required or takes a value, the values it accepts, its
default and the environment variable it reads) and the exit codes with their meaning. The output of
`--json` options is part of the contract too.

- Commands, options and exit codes follow the same rules as configuration: added in minor releases,
  removed or changed only in a major release. A renamed option keeps its old name as an alias.
- A minor release never adds a required argument to an existing command, never changes a default, the
  position of an argument, or whether an option takes a value, and never stops accepting a value.
- The exit codes are `0` (success), `1` (failed while running), `2` (invalid configuration or wrong
  command line), plus `3` for `upgrade` (done except for some tenant databases) and `64` for `task`
  (wrong task or argument). An exit code keeps its meaning.
- Hidden commands and options, the `--help` text and any text printed for people may change.
- `cargo xtask api-diff` compares `docs/cli.json` with the last release, as it does for the HTTP API:
  before 1.0 it only reports breaks; from 1.0 a break fails the gate.

### Backup and export files

Files that Autoxide writes for you to keep: the backup directory of `autoxide backup` (and the
scheduled backup job) and the data export of a tenant (`exports/<id>.jsonl`, downloaded through
`/api/v1/tenant/exports`).

- **Every file says its format version.** A backup has `"format": N` in `backup.json`; an export
  starts with the header line `{"format": "autoxide-tenant-export", "version": N, "tenant_id": …,
  "created_at": …}`.
- **A newer release reads every older file.** Any 1.x restores a backup made by any earlier 1.y
  (the restore brings its data forward with the migrations, as an upgrade does). A release that meets a
  backup with a format number newer than it knows stops before touching the target database and names
  the release that wrote it.
- The format number goes up only when an existing reader could not read the file any more. Adding a
  field to `backup.json` or to the export header does not change it; readers ignore fields they do not
  know.
- The **layout** is the contract: `backup.json`, `database.sqlite` and `files/` in a backup; the header
  and one `{"table": …, "row": {…}}` line per row in an export (ids as UUID text, moments as RFC 3339,
  days as `YYYY-MM-DD`, bytes as base64). The **tables and columns** inside are not: they follow the
  rules of [Database and migrations](#database-and-migrations).
- The tests keep this promise: a small sample backup and a sample export of every format are kept in
  the repository (`crates/app/fixtures/`, `crates/kernel/fixtures/`), never edited once released, and
  every release must read them.
- A backup can be restored only with the release it was made from or a newer one; going back to an
  older release goes through `autoxide rollback`, not through an old backup.

### Rust API for modules

For people who write modules in their own repository ([guide](guides/writing-a-module.md)), the
contract is a **small** part of the public Rust API: what a module needs to declare itself, serve
endpoints, store data and react to events. It is the API that `examples/external-module` uses, and no
more:

| Path | Stable items |
| ---- | ------------ |
| `autoxide_kernel::module` | `Module`, `Manifest`, `StartContext`, `DormantContext`, `Later`, `Stability` |
| `autoxide_kernel::error` | `Error` and its constructors |
| `autoxide_kernel::access` | `Principal` (and `PrincipalSnapshot`), `Permission`, `Risk` and the scope types used to check a permission (`Realm`, `Scope`, `Grant`, `OrgTarget`, `ActorKind`, `AccessPath`) |
| `autoxide_kernel::db` | `Record` (derive), `Queries`, `Find`, `Col`, `Expr`, `Cond`, `Insert`, `Update`, `Delete`, aggregates (`count`, `sum`…), the handles `TenantDb`, `TenantTx`, `ControlPlane`, `AllTenants` and what they return, `Executor` |
| `autoxide_kernel::migration` | `Migration`, `Plan`, `Table`, `Alter`, `Index`, `ForeignKey`, `DataStep`, `schema`, `ModuleMigrations`, `HelperTable`, data upgrades (`DataUpgrade`, `UpgradeContext`) |
| `autoxide_kernel::pagination` | `Page`, `PageQuery`, `NaturalOrderPageQuery`, `SortChoicePageQuery` |
| `autoxide_kernel::response` | `Data`, `Created` |
| `autoxide_kernel::http` | `#[endpoint]`, `routes!`, `Routes`, `Endpoint`, `Deprecation`, `OpenApiDocument`, the derives `Schema`, `Params`, `Validate`, `ValidJson`, the extractors (`Path`, `Query`, `Body`, `State`, `Headers`, `ClientInfo`) and response types (`NoContent`, `Download`, `Redirect`, `Queued`) |
| `autoxide_kernel::event` | `Outbox`, `Event`, `EventInfo`, `Subscription`, `EventHandler`, `Delivered`, `outbox_migration` |
| `autoxide_kernel::job` | `JobQueue`, `EnqueueOptions`, `Job`, `JobRegistration`, `JobHandler`, `JobContext`, `Schedule` |
| `autoxide_kernel::mcp` | declaring tools, prompts and resources (`Tool`, `Prompt…`, `McpResource`, `NoInput`, `PageInput`, `Deleted`) |
| `autoxide_kernel::config` | `Setting`, `ConfigReader`, `Invalid`, `parse_in_range`, `parse_bool`, `DatabaseBackend` |
| `autoxide_kernel::i18n` | declaring translations |
| `autoxide_kernel::tenancy` | `TenantContext`, `TenantId`, `OrgId`, `OrgTree`, `root_of`, `TenantSeed`, `TenantSetting`, `TenantSettings`, `SettingValue`, `parsed_setting`, `migration` (upgrading a table to per-tenant keys) |
| `autoxide_kernel::{privacy, version, time, money, secret}` | `PersonalData`, `DataProcessors` (`Processor`); ETags (`IfMatch`); `Timestamp`, `Date`, `Duration`, `TimeZone`; `Money`; `SecretKey` |
| `autoxide_testkit` | `TestDatabase`, `TestApp`, the request builders, the fakes of stable contracts |
| `autoxide` | `Autoxide` |

Everything else public in `autoxide-kernel` and `autoxide-testkit` is **unstable**, and the Rust `api`
of every module crate (core and official included) is not a contract: use a module through its REST API,
MCP tools and events. Before 1.0 the unstable items move under `autoxide_kernel::unstable::…` (see
[Contract tiers](#contract-tiers-of-the-rust-api)); until then the table above is the promise, whatever
path an item has today. The list is kept in [`xtask/stable-surface.txt`](../xtask/stable-surface.txt) and enforced by
`cargo xtask stable-signatures`: a new `pub` item outside it fails the gate, and signatures are checked only for listed
items; `cargo-semver-checks` compares `autoxide-kernel`, `autoxide-testkit` and `autoxide`.

Rules, as in [Cargo's SemVer guide](https://doc.rust-lang.org/cargo/reference/semver.html):

- A breaking change (removing or renaming a public item, changing a function signature, adding a
  required trait method without a default, …) happens only in a **major** release.
- Before it is removed, an item is marked `#[deprecated]` with a note naming the replacement, for at
  least one minor release.
- New features for modules arrive as new builder functions of `Manifest` or new registration functions
  of `StartContext` (see [Declaring a module](MODULE_GUIDE.md#declaring-a-module)), so existing modules
  compile unchanged.
- `cargo-semver-checks` compares `autoxide-kernel`, `autoxide-testkit` and `autoxide` with the previous release
  on every pull request that touches them and on every release pull request; from 1.0 a break in the listed
  paths fails the check (an item outside the list is outside the promise).
- A new major version of a third-party library does **not** force a major release of Autoxide, and
  does not force modules to change their code. Modules reach the database, HTTP, OpenAPI, input
  checks, migrations and time through the kernel's own layers (`autoxide_kernel::db`, `http`,
  `migration`, `time`…), and the stable public API of the kernel and the test kit carries no type of
  the libraries under those layers (`sea-orm`, `sea-query`, `sqlx`, `axum`, `http`, `tower`, `utoipa`,
  `validator`, `jiff`, `async-trait`). When one of them moves to a new major version, only the kernel
  changes. Only the small set of *vocabulary* libraries (`serde`, `serde_json`, `uuid`, `tokio`,
  `tracing`, `futures-core`, `bytes`) may appear in the contract; a new major version of one of those
  (rare: `serde` 2) is the only library change that is a breaking change. The table is in
  [`docs/MODULE_GUIDE.md`](MODULE_GUIDE.md#stability-of-the-module-contract).
- Until 1.0, modules are being moved onto those layers and the old paths still exist; `cargo xtask
  check` (and `cargo autoxide check` for a module in its own repository) stops a module from depending
  directly on a library the kernel wraps, except the modules still listed as waiting to move. 1.0 is
  released only once every module has moved. A module of your own written against 0.21 follows
  [`UPGRADING-1.0.md`](UPGRADING-1.0.md); `cargo autoxide upgrade` makes the mechanical part of the move.
- The minimum supported Rust version follows recent stable Rust (`rust-toolchain.toml`). Raising it
  happens only in a minor release, never in a patch release, and is listed in the changelog.

#### Contract tiers of the Rust API

The public Rust API has three tiers. Only the first is covered by the rules above.

| Tier | Where | Promise |
| ---- | ----- | ------- |
| **Stable** | The items listed in [Rust API for modules](#rust-api-for-modules) | Semantic Versioning from 1.0: breaks only in a major release, `#[deprecated]` for at least one minor release first |
| **Unstable** | `autoxide_kernel::unstable::<module>`, behind the kernel Cargo feature `unstable` (off by default): every other public item of the kernel and the test kit | May change in any minor release; every change is in the changelog. A module that uses it turns the feature on, so it is plain what it relies on |
| **Internal** | The `autoxide-host` crate: what only the `autoxide` binary uses (logging setup, the Prometheus exporter and `/metrics`, trace export, and `autoxide_host::{backup, config, module, transfer, migration, tenancy, http}`: backup and restore, the binary's log / trace configuration and generated `.env.example`, choosing the modules of a process, copying data between databases, the migration lock and rollback, managing placements and their migrations and upgrades, serving the HTTP app). The last seven are code the kernel itself also runs, kept in the kernel behind the Cargo feature `host` (`autoxide_kernel::host::…`) that only `autoxide-host` turns on (and the test kit, through the feature `testing`, for its own use) | None: modules may not depend on it or name `autoxide_kernel::host` (`cargo autoxide check`, rule `host-tier`) |

The unstable tier holds the contracts of provider connectors (`einvoice`, `zns`, `voice`, `sms`, `push`,
`payment`), features whose shape is still settling (`blocks`, `analytics`, `report`, `automation`,
`custom_fields`, `sync`, the operations helpers such as `find`, `suggest`, `summary`, `work`, `tags`, `bulk`…)
everything of multi-tenancy outside the stable list (`unstable::tenancy`: tenant administration and statuses, `DEFAULT_TENANT`, placements, `DatabaseRegistry`, splitting and merging (`Relocation`), organization-tree settings, `SiteLinks`, sandboxes, distribution, moves, domains, sites, link tokens), of the module contract (`unstable::module`: the registry `Modules`, client-configuration sections, `navigation`), of configuration (`unstable::config`: the kernel's own `Config`, `ConfigSource`, the configuration errors and value types such as `IpRange`),
and `TenantDirectory` (the door to other tenants, see [Tenant isolation](#tenant-isolation-in-the-rust-api)), and the shared services whose shape is not settled: `ai`, `accounts`, `identity`, `mail`, `storage`, `provider`,
`resource`, `entitlement`, `search`, `antispam`, `throttle`, `tokens`, `net`, `ip_hash`, `idempotency`, `upload`,
`numbering`, `reference`, `task`, `doctor` and the value helpers `template`, `decimal`, `csv`, `email`, `slug`,
`phone`, `public_url` (each whole path moved, for example `autoxide_kernel::unstable::search`; the testkit fakes
of `ai` are `autoxide_testkit::ai` behind the testkit feature `unstable`). Of `http`, `access` and `mcp` only the
parts above are stable: `unstable::http` holds assembling the app (`build`, `Extras`, `AppRouter`, `lint`), cache and
download headers, uploads, raw bodies and webhooks; `unstable::access` the permission catalog, dual control, the
`Authenticator` a sign-in module publishes, OAuth access, step-up, sharing and `PostingVerifier`; `unstable::mcp`
background tools and tool deprecations. Serving the app (`serve`, the health routes) is internal
(`autoxide_host::http`). The data paths keep their stable part in
place and moved the rest: hand-written SQL (`unstable::db::SqlQueries` gives every handle `sql(…)`; `Sql`,
`FromRow`, `QUERY_TIMEOUT`), running migrations (`unstable::migration::Migrator` and its errors), the event catalog,
dispatcher and stream hub (`unstable::event`), and the job worker, `JobRecord`, `runs` and `backlog`
(`unstable::job`); the test-only handles are `autoxide_testkit::{all_tenants, control_plane}`. The
full list is in [`docs/research/kernel-contract-1-0.md`](research/kernel-contract-1-0.md#21-phân-loại-70-mô-đun-hiện-có)
(§2.1); before 1.0 every other item outside the stable list moves there too (the inventory is in
[`docs/research/stable-surface-1.0.md`](research/stable-surface-1.0.md), in Vietnamese). Moving an item to
the stable tier is a recorded decision. In a [`Manifest`](MODULE_GUIDE.md#declaring-a-module)
the experimental concepts are declared through `Manifest::unstable`.

Using the unstable tier: turn the feature on for the kernel (and, for the fakes of experimental contracts such as
`FakeSmsSender`, `FakePaymentGateway` or `FakeTextModel`, for the testkit too), then write the `unstable::` path:

```toml
[dependencies]
autoxide-kernel = { version = "…", features = ["unstable"] }

[dev-dependencies]
autoxide-testkit = { version = "…", features = ["unstable"] }
```

```rust
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::Site;
```

Without the feature these paths do not exist, and the stable items that take or return experimental types
(`Manifest::unstable`, the `StartContext` getters of experimental registries…) are not compiled either. Since
0.22, `cargo semver-checks` runs with the default features, so the unstable tier is outside its report; `cargo
xtask stable-signatures` checks that no stable item exposes an experimental type or a type of a library the kernel
wraps (`crates/cli/wrapped-libraries.txt`) in the listed paths. The helpers of the benchmark data commands moved from
`autoxide_kernel::bench_seed` to `autoxide_testkit::bench_seed`. The old paths are listed in the changelog under
**Breaking (Rust)**.

The tier of a **module** (`official` / `experimental`, [`docs/MODULES.md`](MODULES.md)) is separate from the tier of
the kernel API; the Rust `api` of a module crate is not part of the promise at all.

Public enums and structs of the stable tier that are expected to grow are `#[non_exhaustive]` (build structs with
their constructor, add a `_ =>` arm when matching enums); adding a variant or a field to them is not a break. Today
this is done for the module contract (`Stability`, `SelectionError`, `InactiveModule`, `DormantModule`; `Manifest`
has no public fields) and for some operations types; the rest of the stable tier gets it, with a check in
`cargo xtask check`, before 1.0.

#### Tenant isolation in the Rust API

A module reaches the data of the tenant it is handed through `tenant.db()`, and the control-plane tables it owns
through `ControlPlane`. Anything wider goes through a door with its own name:

- sweeping every tenant of the control database: `ControlPlane::sweep_all_tenants`; of the database a job of the
  whole database runs on: `JobContext::sweep_all_tenants` (refused for a job of one tenant). Both take a `CrossTenant`
  reason the module declares (see below; for a job, the module of the job kind), each counted in
  `kernel_all_tenant_queries{module}`;
- a data upgrade rewrites the rows of every tenant by design, like a migration: `UpgradeContext::sweep_all_tenants`,
  with a `CrossTenant` reason the upgrade's module declares (a test loads it with `UpgradeContext::declared_by`);
- opening another tenant, the platform tenant, every tenant, every database or every file store:
  `unstable::tenancy::TenantDirectory` (`open_other_tenant`, `platform_tenant`, `every_tenant`, `every_database`,
  `shared_file_store`, `every_file_store`), from `context.kernel::<TenantDirectory>()` or `DormantContext::tenants()`.
  Each call takes a `CrossTenant` reason (`autoxide_kernel::tenancy::CrossTenant`, a key `<module>.<reason>` and a
  sentence) that the module declares in `Manifest::cross_tenant`; a reason the module did not declare is refused when
  the call runs, and every use is counted in `kernel_cross_tenant_access_total{module, kind}`.

Building or changing a `TenantContext`, building a `JobContext` (`for_tenant`, `for_database`; they accept no
reason until `declared_by(&manifest)` loads the job's own module manifest), and building a `TenantDirectory` by hand
(`autoxide_testkit::tenant_directory`, `TestApp::tenant_directory`: it accepts only the reasons of the manifest given) is
open only to the test kit (feature `testing`). Opening a database (`Database::connect`), its raw
connections (`read`, `write`, `begin_write`, `begin_snapshot`, `database::statement`) and the database configuration
(`DatabaseConfig::read`, `DatabaseUrl::expose`, `ConfigSource::load` / `get`, `unstable::config::Config::read`) are open
only to the binary and the test kit (feature `host`), even when a module turns `unstable` on. A module that declares a
`Setting` under a kernel name (`DATABASE_URL`) still reads it: that is deliberate, and outside what this promises. `cargo autoxide check` builds
each module on its own (`cargo check --lib`), so a module that uses such an item fails even when a workspace turns the
feature on for its tests.

Still open before 1.0 (the work is under way, and these lines go away when it is done): `unstable::tenancy::DatabaseRegistry`
and `DormantContext::tenancy()` still hand out the whole tenant registry, `ControlPlane::all_tenants_in` and
`JobContext::database` still reach a raw database (and `unstable::throttle::Throttle::purge` still accepts one),
`ControlPlane::all_tenants`, `JobContext::all_tenants` and `UpgradeContext::all_tenants` still take a free-form reason
rather than a declared `CrossTenant` (the `sweep_all_tenants` of each already do), and
`unstable::tenancy::resolve_link_token` still takes the whole registry (`TenantDirectory::resolve_link_token` takes a
declared reason). New code
uses `TenantDirectory`; the rest leaves the module-facing API before 1.0.

**What this does not promise.** These rules keep a module from reaching another tenant's data by mistake, and make a
deliberate cross-tenant access visible (a named call, a declared reason, a metric, a list reviewed with every change).
They are not a sandbox: a module runs inside the server process with the server's permissions, so a module written to
do harm can get around them (read the process environment, open its own connection). Run only modules you trust.
Running untrusted code in isolation is planned as WebAssembly plugins, after 1.0.

### TypeScript and Python SDKs

The SDKs (`sdk/typescript`, `sdk/python`) are generated from `docs/openapi.json` and carry the same
version. They follow the REST rules: a minor release adds methods and optional fields; a method or type
disappears only in a major release. Deprecated endpoints stay in the SDKs until their sunset date. In the
Python SDK, the names of the types made for nested objects (e.g. `OrderShipTo`) are not stable: use the
types named in `docs/openapi.json`, or none.

## What is not covered

These may change in any release, including patch releases where it fixes a bug:

- **Experimental modules** (tier `experimental` in [`docs/MODULES.md`](MODULES.md), off by default):
  their endpoints, tools, events, settings and Rust API may change between minor releases, breaking
  changes included. Every change is in the changelog, and moving their data to a new release is
  described in the upgrade notes when it needs a manual step.
- Anything marked **experimental** elsewhere: OpenAPI operations with `"x-stability":
  "experimental"`, MCP tools with `"stability": "experimental"`, and features whose documentation
  says "experimental".
- The unstable and internal tiers of the Rust API (see [Contract tiers of the Rust
  API](#contract-tiers-of-the-rust-api)).
- **Advanced settings**: every variable of `.env.example` that is not in the [stable list](#configuration).
- **GraphQL** (`/api/v1/graphql`): it projects the REST operations, but its field names and limits may
  change in a minor release. Programs that need the promise use REST.
- The Rust `api` of every module crate, core and official modules included.
- Rust items that are not public: `pub(crate)` and private items, `#[doc(hidden)]` items, and
  everything in a module crate outside `api` and `module(…)`. The sample module `notes` and the
  `xtask` crate are not part of the contract at all.
- Log lines: their format, messages and fields. Metric names and labels follow the changelog but
  are not frozen.
- Human-readable text: error `message`s, translations, descriptions in OpenAPI and MCP, CLI output
  without `--json`, the `--help` text.
- Database tables, columns and indexes (see above), the order of items where the API does not
  promise one, and performance figures.

## Supported platforms

What the project builds, tests and fixes bugs for. Outside this list Autoxide may work, but the CI does not test it
and a problem that only shows there may not be fixed. `autoxide doctor` reports the database version it finds
(check `database_version`) and warns when it is outside the list; the server still starts.

### Databases

| Database   | Supported                                            | Tested by the CI                                   |
| ---------- | ---------------------------------------------------- | -------------------------------------------------- |
| PostgreSQL | 16, 17, 18, 19 — the majors the PostgreSQL project still maintains, from 16 up; **19 recommended** | 16 on every pull request; 16, 18 and 19 on every push to `main` (so before every release) and every night |
| SQLite     | 3.45 or newer                                        | the SQLite bundled in the binary (3.54)           |

- **PostgreSQL policy.** A new PostgreSQL major is added in a minor release once the full gate passes on it, and the
  CI tests every supported major (today 16, 18 and 19; 19 is the recommended one for new installations). A major is dropped only after the
  [PostgreSQL project](https://www.postgresql.org/support/versioning/) stops maintaining it (PostgreSQL 16: November
  2028), announced in the changelog one minor release ahead; `doctor` warns from that date. Upgrading PostgreSQL itself
  (`pg_upgrade`, dump and restore) needs nothing from Autoxide.
- **SQLite.** The official binaries and the image bundle SQLite, so the version does not depend on the operating
  system. Only a build that you link to the system SQLite can be older; such a build is not tested.
- Managed PostgreSQL services (and PostgreSQL-compatible proxies such as PgBouncer in session mode) work when they speak
  the PostgreSQL protocol of a supported major; products that only resemble PostgreSQL are not supported.

### Operating systems and CPU architectures

| Artifact                        | Platforms                                                                    |
| ------------------------------- | ---------------------------------------------------------------------------- |
| Docker image                    | `linux/amd64`, `linux/arm64` (Debian 13 base, distroless)                    |
| Linux binary                    | `x86_64` and `aarch64` (`*-unknown-linux-gnu`), glibc 2.41 or newer (Debian 13, Ubuntu 25.04 and later) |
| macOS binary                    | Apple silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`), macOS 11 or newer |
| Windows binary                  | `x86_64-pc-windows-msvc`, Windows 10 / Server 2016 or newer; not signed       |
| Build from source               | any target that the [MSRV](#minimum-supported-rust-version-msrv) supports at Rust tier 1 or 2 with `std` |

- Production servers: the image, or the Linux binary. The macOS and Windows binaries are for development and trying
  Autoxide; the release CI builds them, but the test suite runs on Linux.
- On an older Linux (glibc below 2.41) use the image, or build from source on that system.
- A platform is removed only in a minor release announced in the changelog one minor release ahead.

## Building from source

### Minimum supported Rust version (MSRV)

The MSRV is the `rust-version` of the workspace `Cargo.toml` (today the release before the pinned toolchain in
`rust-toolchain.toml`). Policy:

- The repository builds and its library crates compile with the MSRV; CI has a job that builds the workspace with
  exactly that version, so a newer language feature cannot slip in unnoticed.
- The pinned toolchain (`rust-toolchain.toml`, used by developers, CI and the Docker image) is newer than the MSRV and
  moves forward with stable Rust; the MSRV is raised only when a dependency or a feature needs it, never in a patch
  release, and the raise is listed in the changelog.
- Modules in other repositories need at least the MSRV. The external-module example uses the same `rust-version`
  (checked by `cargo xtask check`).

### Cargo features

The default build has every feature a production server needs. These optional features exist:

| Crate                | Feature            | What it does                                                        | In releases | Contract |
| -------------------- | ------------------ | ------------------------------------------------------------------- | ----------- | -------- |
| `autoxide`           | `avif`             | AVIF thumbnails (`AUTOXIDE_MEDIA_AVIF`); pulls the `rav1e` encoder   | Off         | Stable   |
| `autoxide`           | `bench-seed`       | `task <module>.bench_seed` generates sample data for measurements    | Off         | None     |
| `autoxide-kernel`    | `permission-audit` | Test-only: builds routes without the permission layer for audits     | Off         | None     |
| module crates        | `testing`          | Test helpers a module shares with `autoxide-testkit`                 | Off         | None     |
| module crates        | `bench-seed`, `avif` | Forwarded from the `autoxide` features above                       | Off         | As above |

"None" means not part of the compatibility promise: never enable these in an application. Features are additive; a
new feature never changes the default build.

### Reproducible builds

The release image is built with the aim that the same source gives the same binary. This is a goal: no automated test builds
twice and compares yet, so do not rely on byte-for-byte identity. What is in place:

- `Cargo.lock` is committed and every release build uses `--locked`; the toolchain is pinned (`rust-toolchain.toml`, the
  Docker `RUST_VERSION`), and the base images are pinned by digest.
- The Dockerfile builds in a fixed directory and passes `--remap-path-prefix` so no build path ends up in the binary,
  and `SOURCE_DATE_EPOCH` (the commit time of the release) is used for every timestamp, including the release archives
  (sorted, with fixed owner and modification time).
- To compare a release with your own build: rebuild from the tag with the same Dockerfile, copy
  `/usr/local/bin/autoxide` out of your image, unpack the release archive (`tar -xzf autoxide-X.Y.Z-<target>.tar.gz`) and
  compare `sha256sum` of the two `autoxide` files. (`SHA256SUMS` lists the archives, not the binary inside.) A difference
  is not proof of tampering: a different base image digest or target architecture also changes the binary.
  [`docs/VERIFYING.md`](VERIFYING.md) shows how to verify signatures and attestations, which is the supported check.

### Software bill of materials (SBOM)

Every release carries two lists of what is inside:

- **Rust crates in the binary.** The binary is built with `cargo auditable`, which embeds the exact dependency list
  in the executable. Tools such as `cargo audit bin autoxide`, Syft, Trivy or Grype read it, so a vulnerability scanner
  sees the Rust crates even in a stripped binary.
- **CycloneDX file.** `autoxide.cdx.json` (CycloneDX 1.5, generated from `Cargo.lock` by `cargo cyclonedx`) is attached to the
  GitHub Release and attested; the image also carries an SPDX SBOM (`sbom.spdx.json`).

## Support

From 1.0 each major version has long-term support:

- The latest minor release gets every fix; the previous minor release gets security fixes for **3 months** after the next
  minor release; when a new major version comes out, the last minor release of the previous major version gets
  security fixes for **6 months**. Older releases are not patched. The table is in
  [`SECURITY.md`](../SECURITY.md#supported-versions).
- **Backporting.** A fix is made on `main` first. For a supported older line, a maintainer cherry-picks it onto a
  `release/X.Y` branch cut from the latest `vX.Y.Z` tag, ships it as the next patch release (`X.Y.Z+1`) with only that
  fix, and runs the full gate on both databases first. A patch release never contains new features, new required
  settings or contract changes, so it is safe to install on its own.
- Compatibility between versions of the **database** (which version you can upgrade from, manual steps) is stated in
  the changelog of each release.
How releases are made is in [`docs/RELEASING.md`](RELEASING.md) (in Vietnamese).
