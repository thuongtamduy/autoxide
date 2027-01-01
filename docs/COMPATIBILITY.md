# Compatibility policy

## Versions 0.x

While the version is `0.x`, any release may change the HTTP API, the Rust contract, unreleased migrations and
settings without notice. Every user-visible change is in [`CHANGELOG.md`](../CHANGELOG.md); breaks go under
**Changed** or **Removed** with what to do instead.

The rest of this page is the promise from the first stable major version (`1.x`) on. Its checks
(`cargo xtask api-diff`, `cargo xtask semver`, the `migration-safety` check) already run on every change: with major version
`0` they only report a break (log, CI job summary); from `1` on a break fails the gate.

## Semantic Versioning

[Semantic Versioning](https://semver.org), one version number for the server, the Rust crates and the SDKs.

| Release | Example         | May contain                                                         |
| ------- | --------------- | ------------------------------------------------------------------- |
| Patch   | `1.4.0 → 1.4.1` | Bug and security fixes. No new features, no new settings to set.    |
| Minor   | `1.4.1 → 1.5.0` | New features, endpoints, settings, deprecations. No breaks.         |
| Major   | `1.9.3 → 2.0.0` | Breaking changes, each listed with what to do instead.              |

A **break** is any change after which a client, installation or module that followed the documentation stops working
unchanged.

## At a glance

| Tier | What | Promise |
| ---- | ---- | ------- |
| **Stable** | Of the core and official modules ([`docs/MODULES.md`](MODULES.md)): REST `/api/v1` and `docs/openapi.json` (extensions, generated SDKs), error codes, MCP tools, events and webhooks, the CLI (`docs/cli.json`), backup and export files, migrations that never break a running installation, [stable settings](#configuration), the [stable Rust API for modules](#rust-api-for-modules) | Breaks only in a major release |
| **Experimental** | Experimental modules (none ships with the core today), operations, tools and events marked experimental | May change in a minor release; every change in the changelog |
| **Unstable** | The rest of the kernel and test kit (`autoxide_kernel::unstable::…`), the Rust `api` of every module but `files` and `notifications`, advanced settings | May change in a minor release; user-visible changes in the changelog |
| **Internal** | `autoxide-host`, database tables, log lines, text for people | None |

## What is a stable contract

Applies to the **core** and **official** modules only.

### REST API and OpenAPI

Contract: `docs/openapi.json`, served at `/api/v1/openapi.json`.

- Within `/api/v1` nothing breaks in any release: no endpoint removed or renamed, no required input added, no response
  field removed or retyped, no status code changes meaning.
- A breaking change is a **new endpoint**. The old one keeps working unchanged and is deprecated
  (`Manifest::deprecations`): marked `deprecated` in OpenAPI, responses carry `Deprecation`, `Sunset` and `Link`
  headers (RFC 9745, RFC 8594) pointing to the replacement.
- A deprecated endpoint is removed only after its **sunset date**: at least **six months** after the deprecating
  release, never in a patch release.
- Minor releases may **add** endpoints, optional request fields, query parameters, response fields, headers and new
  response enum values. Clients must ignore unknown response fields and treat an unknown enum value as "other".
- `/api/v2` would appear only in a major release; `/api/v1` keeps running alongside it for at least one more major
  release.
- `cargo xtask api-diff` checks every change against the last release.

### Error codes

The `code` of an error (`notes.title_taken`, `validation_failed`…) is a contract.

- Never renamed, never reused with another meaning.
- A request that failed with a code fails with the same code after a minor release.
- New codes may come in a minor release, for new failures; clients handle unknown codes by HTTP status.
- `message`, its translations and `errors[].detail` are for people and may change in any release.

### Configuration

Stable: the names, meaning and defaults of the settings below (what an installation needs; the ones
[`docs/DEPLOY.md`](DEPLOY.md) describes).

| Group | Stable settings |
| ----- | --------------- |
| Database | `DATABASE_URL`, `DATABASE_READ_URL`, `AUTOXIDE_DATABASE_READ_CONNECTIONS`, `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` |
| Secrets | `AUTOXIDE_SECRET_KEY`, `AUTOXIDE_SECRET_KEY_PREVIOUS`, `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`, `AUTOXIDE_KEY_STORE` |
| Process | `AUTOXIDE_MODULES`, `AUTOXIDE_PROCESS_ROLE`, `AUTOXIDE_MIGRATE_ON_START`, `AUTOXIDE_STARTUP_TASKS`, `AUTOXIDE_JOBS_CONCURRENCY`, `AUTOXIDE_UPDATE_CHECK` |
| First administrator | `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_FILE` |
| HTTP | `AUTOXIDE_HTTP_ADDRESS`, `AUTOXIDE_HTTP_PUBLIC_URL`, `AUTOXIDE_HTTP_CORS_ORIGINS`, `AUTOXIDE_HTTP_CLIENT_IP_HEADER`, `AUTOXIDE_HTTP_TRUSTED_PROXIES`, `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, `AUTOXIDE_HTTP_API_DOCS`, `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`, `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`, `AUTOXIDE_HTTP_METRICS`, `AUTOXIDE_HTTP_METRICS_ADDRESS`, `AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, `AUTOXIDE_HTTP_RATE_LIMIT_BURST`, `AUTOXIDE_HTTP_RATE_LIMIT_STORE` |
| Logs and traces | `AUTOXIDE_LOG_LEVEL`, `AUTOXIDE_LOG_FORMAT`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` |
| Mail | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` |
| Files | `AUTOXIDE_FILES_DIR`, `AUTOXIDE_FILES_S3_BUCKET`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, `AWS_ENDPOINT_URL` |
| Backups | `AUTOXIDE_BACKUP_INTERVAL_HOURS`, `AUTOXIDE_BACKUP_KEEP`, `AUTOXIDE_BACKUP_INCLUDE_FILES` |
| Tenancy | `AUTOXIDE_TENANCY_MODE` |
| Sign-in | `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`, `AUTOXIDE_AUTH_SESSION_IDLE_MINUTES`, `AUTOXIDE_AUTH_SELF_REGISTRATION`, `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL`, `AUTOXIDE_AUTH_INVITATION_URL`, `AUTOXIDE_AUTH_TOTP_ISSUER`, `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` |

Stable settings:

- Never removed or renamed in a minor release. A rename adds the new name and the **old name keeps working**, with a
  startup-log warning naming the new one, for at least one minor release and six months; it goes only in a major
  release. `autoxide config` and `autoxide doctor` show the same warning; `.env.example` lists both names. When both
  are set the new name wins (a different old value is reported). Warnings never print the value.
- A default that changes behaviour (for example a stricter limit) changes only in a major release, unless it fixes a
  security problem (then under **Security** in the changelog).
- New settings always have a default, so an existing `.env` keeps working.
- `AUTOXIDE_MODULES` follows the same rules: a module never moves from official to experimental (off by default)
  within a major version.

Every other variable in `.env.example` is **advanced** (tuning, optional features, per-module settings): it may be
renamed, removed or get another default in a minor release, always in the changelog; a rename keeps the old name
with a warning when that is cheap. Promoting a setting to stable is a recorded decision, in the changelog.

### Database and migrations

- A newer release always reads an older one's data: start the new binary (or `autoxide migrate up`). Any 1.x upgrades
  directly to any later 1.x, no stop at each minor. CI tests the upgrade from the previous release on SQLite and
  PostgreSQL.
- A released migration is never edited; changes come as new migrations.
- Every migration has a `down` step. To go back: back up first (going down may drop data only the new release
  stores), run `autoxide migrate down <module> --steps <n>` with the **new** binary for each migration it added
  (changelog and `autoxide migrate status` show which), then start the old binary.
- SQLite and PostgreSQL are supported in every release. The supported PostgreSQL major may change in a
  minor release, announced in the changelog one minor release ahead.
- Tables are **not** a contract: they belong to their module and may change in any release. Use the API, not SQL.

### MCP tools

`docs/mcp-tools.json` (served by the MCP endpoint) follows the REST rules: a tool keeps its name, accepts every input
it accepted and returns every field it returned. A tool that must change is replaced by a new one and the old one
deprecated with a sunset date at least six months ahead (`Deprecation::tool`). A tool never needs a broader permission
than before.

### Events and webhooks

Contract: `docs/events.json` (`autoxide events-manifest`, generated from `Manifest::events`): per event its name,
publishing module, scope (`unit`: payload states `org_id`; `tenant`: it does not), the permission to receive it,
whether its module is experimental, its deprecation, and its payload JSON Schema (`payload` = a webhook's
`data.payload`). Modules listen by name; webhooks send the name in `type`.

- An event keeps its name and scope. Its payload may gain **optional** fields in a minor release; never loses,
  retypes or makes optional a field, never gains a required one (events recorded before an upgrade are delivered
  after it without the new field). Receivers ignore unknown fields.
- A breaking change (name, removed or retyped field, scope) is a **new name** with a version suffix
  (`notes.note_created_v2`) next to the old one. The old one is deprecated (`EventInfo::deprecated(since, successor)`)
  and keeps being published with the same payload until the next major release; `docs/events.json` and
  `GET /api/v1/webhooks/events` show deprecation and successor.
- The webhook request (`webhooks` section of `docs/openapi.json`: signed body with `type`, `timestamp`,
  `data`, and the `webhook-*` headers) follows response rules: fields and headers may be added, never removed, made
  optional or retyped.
- `cargo xtask api-diff` compares `docs/events.json` and the `webhooks` section with the last release: a removed event
  (deprecated or not), changed scope, payload change against the rules above, removed payload schema, removed or
  retyped webhook body field, or removed header is a break.
- Every event of the kernel and of core and official modules has a payload schema. An experimental module's event may
  have `payload: null`; changes to an experimental event's payload are only warnings.

### OpenAPI extensions

Operation extensions in `docs/openapi.json` that programs rely on; `api-diff` checks them with the operation:

| Extension | Meaning | Break |
| --------- | ------- | ----- |
| `x-public: true` | Callable without signing in | Removing it |
| `x-end-users: true` | Callable by a signed-in end user | Removing it |
| `x-approval` | An AI agent's call waits for a person's approval | Adding it |
| `x-approval-unless` | With `x-approval`: a body holding exactly these values runs at once | Changing or removing it |
| `x-idempotency: "required"` | `Idempotency-Key` header required | Adding it |
| `x-stability: "experimental"` | Not covered by this policy | Adding it to a stable operation |
| `x-permissions` | Permissions that allow the call | Any change is reported for review |
| `x-sunset` | Sunset date of a deprecated operation | — |

`x-data-class` and `x-autoxide-untrusted` label data and are not a contract. Changes to an experimental operation,
tool or event are warnings only.

### Command line

Contract: `docs/cli.json` (`autoxide cli-manifest`, generated from the command definitions): commands, subcommands,
options and positional arguments (name, short form, aliases, position, required, takes a value, accepted values,
default, environment variable), exit codes, and the output of `--json` options.

- Same rules as configuration: added in minor releases, removed or changed only in a major. A renamed option keeps its
  old name as an alias.
- A minor release never adds a required argument, changes a default, an argument's position or whether an option takes
  a value, or stops accepting a value.
- Exit codes keep their meaning: `0` success, `1` failed while running, `2` invalid configuration or command line,
  `64` for `task` (wrong task or argument).
- Hidden commands and options, `--help` and other text for people may change.
- `cargo xtask api-diff` compares `docs/cli.json` with the last release.

### Backup and export files

The backup directory of `autoxide backup` (and the scheduled backup job), and a tenant's data export
(`exports/<id>.jsonl`, via `/api/v1/kernel/tenants/{id}/exports`).

- **Every file states its format version:** `"format": N` in `backup.json`; an export starts with
  `{"format": "autoxide-tenant-export", "version": N, "tenant_id": …, "created_at": …}`.
- **A newer release reads every older file.** Any 1.x restores a backup of any earlier 1.y (migrations bring the data
  forward). A release that meets a newer format number stops before touching the target database and names the
  release that wrote it.
- The format number goes up only when an existing reader could no longer read the file. New fields in `backup.json`
  or the export header do not change it; readers ignore unknown fields.
- The **layout** is the contract: `backup.json`, `database.sqlite` and `files/` in a backup; the header and one
  `{"table": …, "row": {…}}` line per row in an export (ids as UUID text, moments RFC 3339, days `YYYY-MM-DD`, bytes
  base64). Tables and columns inside follow [Database and migrations](#database-and-migrations).
- Sample backups and exports of every format (`crates/app/fixtures/`, `crates/kernel/fixtures/`) are never edited once
  released, and every release must read them.
- A backup restores only on its own release or newer; going back to an older release uses `autoxide rollback`, not an
  old backup.

### Rust API for modules

For modules in their own repository ([guide](MODULE_GUIDE.md#a-module-in-its-own-repository)) the contract is a **small** part of the
public Rust API — what a module needs to declare itself, serve endpoints, store data and react to events (what
`examples/external-module` uses), plus the Rust `api` of the `files` module (for modules that work with uploaded files) and of the `notifications` module
(for modules that notify people):

| Path | Stable items |
| ---- | ------------ |
| `autoxide_kernel::module` | `Module`, `Manifest`, `StartContext`, `DormantContext`, `Later`, `LaterContributions`, `Stability` |
| `autoxide_kernel::error` | `Error` and its constructors |
| `autoxide_kernel::stream` | `ByteStream` (file content read chunk by chunk) |
| `autoxide_kernel::access` | `Principal` (and `PrincipalSnapshot`), `Permission`, `Risk` and the scope types used to check a permission (`Realm`, `Scope`, `Grant`, `OrgTarget`, `ActorKind`, `AccessPath`); `AccountVerification`, `PhoneVerification`, `IdentityVerification` and `IdentityMethod` (whether an account proved its phone number, or its identity), `IdentityRecorder` with `IdentityConfirmation` (records the latter) |
| `autoxide_kernel::db` | `Record` (derive), `Queries`, `Find`, `Col`, `Expr`, `Cond`, `Insert`, `Update`, `Delete`, aggregates (`count`, `sum`…), the handles `TenantDb`, `TenantTx`, `ControlPlane`, `AllTenants` and what they return, `Executor` |
| `autoxide_kernel::migration` | `Migration`, `Plan`, `Table`, `Alter`, `Rebuild`, `Index`, `ForeignKey`, `DataStep`, `schema`, `ModuleMigrations`, `HelperTable`, `helper_tables`, `drop_helper_tables`, data upgrades (`DataUpgrade`, `UpgradeContext`) |
| `autoxide_kernel::pagination` | `Page`, `Pagination`, `PageQuery`, `NaturalOrderPageQuery`, `SortChoicePageQuery`, `PageRequest`, `Order`, `MAX_LIMIT`, `page_of` (a list not in the database) |
| `autoxide_kernel::response` | `Data`, `Created`, `Accepted`, `AcceptedAt`, `Problem`, `ProblemField` |
| `autoxide_kernel::http` | `#[endpoint]`, `routes!`, `Routes`, `Endpoint`, `Deprecation`, `OpenApiDocument`, the derives `Schema`, `Params`, `Validate`, `ValidJson`, the extractors (`Path`, `Query`, `Body`, `State`, `Headers`, `ClientInfo`) and response types (`NoContent`, `Download`, `StreamedDownload` with `RangeRequest`, `RequestedRange` and `IsHead`, `Redirect`, `Queued`) |
| `autoxide_kernel::search` | `fold`, `normalize`, `word_key` (what they return for a text is part of the promise: modules store it), `TextSearch` (`page`, `matches`), `TextQuery`, `create_text_index`, `drop_text_index` |
| `autoxide_kernel::template` | `Variable` (a variable a tenant-written template may use) |
| `autoxide_kernel::event` | `Outbox`, `Event`, `EventInfo`, `Subscription`, `EventHandler`, `Delivered` |
| `autoxide_kernel::job` | `JobQueue`, `EnqueueOptions`, `Job`, `JobRegistration`, `JobHandler`, `JobContext`, `Schedule` |
| `autoxide_kernel::imports` | bulk import of CSV / Excel files: `Importer`, `ImportColumn`, `ColumnKind`, `ImportHandler`, `ImportContext`, `ImportBatch`, `ImportRow` |
| `autoxide_kernel::exports` | bulk export to CSV files: `Exporter`, `ExportColumn`, `ExportHandler`, `ExportContext`, `ExportRow`, `ExportValue`, filters (`ExportFilter`, `FilterKind`, `ExportFilters`) |
| `autoxide_kernel::mcp` | declaring tools, prompts and resources (`Tool`, `Prompt…`, `McpResource`, `NoInput`, `PageInput`, `Deleted`) |
| `autoxide_kernel::config` | `Setting`, `ConfigReader`, `Invalid`, `parse_in_range`, `parse_bool`, `DatabaseBackend` |
| `autoxide_kernel::i18n` | declaring translations |
| `autoxide_kernel::program` | `name`, `command` (the running program's name in messages that name a command) |
| `autoxide_kernel::tenancy` | `TenantContext`, `TenantId`, `OrgId`, `OrgTree`, `root_of`, `RequestDomain` (the tenant's own domain a request came through), `CrossTenant`, `TenantSeed`, `TenantSetting`, `TenantSettings`, `SettingValue`, `parsed_setting`, `SettingGuard` with `ProposedSetting`, `SettingChanged`; links in mail: `link_token`, `split_link_token`, `OptionalTenant`, `TenantDirectory` (`resolve_link_token`, `ensure_writable`), `SiteLinks` (`link`); `CallerScope` and `UnitScope` (who asks a search source or a figure, and about which units) |
| `autoxide_kernel::find` | Global search: `FinderSource`, `Found`, `SearchQuery`, `SearchFilter`, `SearchOp` |
| `autoxide_kernel::figures` | Overview figures: `FigureSource`, `Figure`, `FigureValue` |
| `autoxide_kernel::resource` | naming your records for other modules: `ResourceResolver`, `Resource` (`new`, `title`, `url`), registered with `StartContext::resource_type` |
| `autoxide_kernel::content` | [Content a scanner may read](guides/content-scanning.md). Declaring and loading: `ContentKind`, `ContentField`, `Reading`, `EVERY_OTHER_INPUT`, `ContentSource`, `MAX_IDS`, `ContentRecord`, `ContentText`, `ContentPicture`, `Want`. Scanning: `Contents`, `ContentChange`, `ContentChecker`, `Verdict`, `Coverage`, `Finding`, `Place`, `OutsideUse` |
| `autoxide_kernel::mail` | `Mailer` (`send`, `send_in`, `rate`), `Mail`, `MailPriority`, `MailRate`, `MailRecheck`, `MailTemplate`, `Rendered`, `DELIVERY_FAILED` |
| `autoxide_kernel::inbound` | webhooks a tenant's provider sends to a module: `InboundWebhook`, `InboundReceiver`, `InboundRequest`, `InboundCheck`, `InboundAnswer`, `InboundWebhooks` (`url`, `path`), `REMEMBERED_DAYS` |
| `autoxide_kernel::public_url` | `PublicUrl` (`base`, `link`) |
| `autoxide_kernel::{privacy, version, time, currency, secret}` | `PersonalData`, people without an account (`Subject`, `SubjectData`, `SubjectConsents` and the types it takes), `DataProcessors` (`Processor`), retention (`RetentionPolicy`, `DataCategory`, `Keep`), masking personal fields (`MASK`, `mask_email`, `mask_phone`, `mask_text`, `mask_url`, `SensitiveReads`); ETags (`IfMatch`, `Masked`) and the version of a record in a body or a tool (`text`, `expected`, `require`); `Timestamp`, `Date`, `Duration`, `TimeZone`, `DateTime`, `TimeOfDay`, `Weekday`, `TimeUnit`, `Precision`, `ParseError`; `Currency`, `CURRENCIES`; `SecretKey`, `Sealer`, `is_sealed`, and for signatures `hmac_sha256`, `hex`, `constant_time_eq` |
| `autoxide_kernel::antispam` | `SpamGuard` (`check`), `Submission`, `Limits`, `Checked` (`claim`, `retry_after`), `Verdict`, `Claim`: spam protection of a public form |
| `autoxide_kernel::throttle` | `Throttle` (`new`, `with_lock`, `hit`, `refund`, `clear`), `Outcome`, `address_key`: limits counted per key |
| `autoxide_kernel::database` | `Database` (the handle a test gets from `TestDatabase::connect`; opening one is internal) |
| `autoxide_testkit` | `TestDatabase`, `TestApp`, the request builders, the MCP client (`mcp::McpClient` and its request / result types), the fake users (`FakeUsers`), the fakes of stable contracts (`FakeTenantSettings`, `FakeMailer`, `FakeAccountVerification`), `signed_in_long_ago` (a caller whose sign-in is not recent), the test-only handles `all_tenants` and `control_plane`, the module checks (`leak_check`, `branch_leak_check`, `cursor_leak_check`, `schema_snapshot`, `schema_ownership_violations`, `schema_tenancy_violations`, `module_openapi`, `check_openapi_snapshot`), `TEST_DATABASE_URL` |
| `autoxide` | `Autoxide` |
| `autoxide_files` | `module`; in `api`: `Files` (`find`, `open`, `open_cleaned`, `cleaned_size`, `public_files`, `public_now`), `FileInfo`, `OpenedFile`, `PublicFile`, `PublicThumbnail`, `Attachments` (`attach`, `detach`, `list`, `open`, `open_cleaned`), `RecordKey`, `RecordFiles` (`new`, `dormant`, `store` with `NewFile`, `withdraw`, `hide`, `show`, `keep`, `unkeep`, `hold_evidence`, `evidence`, `open_evidence`, `release_evidence`) with `Which`, `Stopped`, `Shown`, `Kept`, `Held`, `Evidence`, `Scanner`, `ScanVerdict`, `ScanError` |
| `autoxide_notifications` | `module`; in `api`: `Notifier` (`declare`, `notify`), `NotificationKind`, `NotificationTemplate`, `Variable`, `Category`, `Channel`, `Notification`, `Reason`, `Recipient`, `HolderGroup`, `HolderUnits` with `UnitShare` and `MAX_UNITS`, `Outcome`, `Skipped`, `SkipReason`; `testing::FakeNotifier` |
| `autoxide_address` | `module`; in `api`: `AdministrativeUnits` (`provinces`, `communes`, `replacements`, `validate`), `AdministrativeUnit`, `UnitMapping`, `Address`, `AddressInput`, `testing::FakeAdministrativeUnits` |

The table is the promise, whatever path an item has today. Everything else public in `autoxide-kernel` and
`autoxide-testkit` is **unstable** (see [Contract tiers](#contract-tiers-of-the-rust-api)). The Rust `api` of a module
crate (core and official included) is not a contract — use a module through its REST API, MCP tools and events — with
three exceptions (above), which business modules in other repositories call: `autoxide_files::api`, to read uploaded files,
attach files to their records or store files they make, get the public addresses of files and stop the files on their records from being public;
`autoxide_notifications::api`, to notify people; and `autoxide_address::api`, to check addresses against the administrative units.
The list is [`xtask/stable-surface.txt`](../xtask/stable-surface.txt), enforced by `cargo xtask stable-signatures`: a
new `pub` item outside it fails the gate; signatures are checked for listed items.

Rules ([Cargo's SemVer guide](https://doc.rust-lang.org/cargo/reference/semver.html)):

- Breaking changes (removing or renaming a public item, changing a signature, adding a required trait method without a
  default, …) only in a **major** release.
- Before removal an item is `#[deprecated]`, naming the replacement, for at least one minor release.
- New module features arrive as new `Manifest` builder functions or `StartContext` registration functions
  ([Declaring a module](MODULE_GUIDE.md#declaring-a-module)), so existing modules compile unchanged.
- `cargo-semver-checks` compares `autoxide-kernel`, `autoxide-testkit`, `autoxide`, `autoxide-files`,
  `autoxide-notifications` and `autoxide-address` with the previous release on every
  pull request touching them and every release pull request; a break in the listed paths fails it (an item outside the
  list is outside the promise). It runs with default features, so the unstable tier is outside its report.
- A new major version of a third-party library does **not** force a major Autoxide release or module changes. Modules
  reach the database, HTTP, OpenAPI, input checks, migrations and time through kernel layers (`autoxide_kernel::db`,
  `http`, `migration`, `time`…); the stable API carries no type of the wrapped libraries (`sea-orm`, `sea-query`,
  `sqlx`, `axum`, `http`, `tower`, `utoipa`, `validator`, `jiff`, `async-trait`), so only the kernel changes. Only the
  *vocabulary* libraries (`serde`, `serde_json`, `uuid`, `tokio`, `tracing`, `futures-core`, `bytes`) may appear; a new
  major of one of those (rare: `serde` 2) is the only library change that breaks. Table:
  [`docs/MODULE_GUIDE.md`](MODULE_GUIDE.md#stability-of-the-module-contract).
- `cargo xtask check` (and `cargo autoxide check` for an external module) stops a module from depending directly on a
  wrapped library, except modules listed in `xtask/library-baseline.txt` (only shrinks).
- MSRV raises: see [MSRV](#minimum-supported-rust-version-msrv).

#### Contract tiers of the Rust API

Only the first tier is covered by the rules above.

| Tier | Where | Promise |
| ---- | ----- | ------- |
| **Stable** | The items in [Rust API for modules](#rust-api-for-modules) | Breaks only in a major release, `#[deprecated]` for at least one minor release first |
| **Unstable** | `autoxide_kernel::unstable::<module>`, behind the kernel Cargo feature `unstable` (off by default): every other public item of the kernel and test kit | May change in any minor release; every change in the changelog. A module using it turns the feature on, so its reliance is visible |
| **Internal** | `autoxide-host`: what only the binary uses (logging setup, Prometheus exporter and `/metrics`, trace export, and `autoxide_host::{backup, config, database, module, transfer, migration, tenancy, http}`: backup and restore, the binary's log / trace configuration and generated `.env.example`, opening a database (`Database::connect` and the other `Database` methods but `backend()`, `DatabaseError`) and checking it, whether a caller's `traceparent` is trusted (`autoxide_kernel::host::telemetry`), choosing a process's modules, copying data between databases, the migration lock and rollback, building the tenant registry, serving the HTTP app). The last eight are kernel code behind the Cargo feature `host` (`autoxide_kernel::host::…`), turned on only by `autoxide-host` (and the test kit via `testing`, for its own use) | None: modules may not depend on it or name `autoxide_kernel::host` (`cargo autoxide check`, rule `host-tier`) |

The unstable tier holds:

- provider connector contracts (`sms`, `push`); features still settling (`sync`, operations helpers `find`, `work`,
  `connections`, `approvals`);
- `unstable::tenancy`: multi-tenancy outside the stable list (tenant administration and statuses, `DEFAULT_TENANT`,
  `DatabaseRegistry`, organization-tree settings, domains, sites) and the doors of `TenantDirectory` to other tenants
  ([Tenant isolation](#tenant-isolation-in-the-rust-api));
- `unstable::module` (registry `Modules`, client-configuration sections, `navigation`); `unstable::config` (the
  kernel's `Config`, `ConfigSource`, configuration errors and value types such as `IpRange`);
- shared services not yet settled, each whole path moved (e.g. `autoxide_kernel::unstable::accounts`): `accounts`,
  `storage`, `provider`, `entitlement`, `tokens`, `net`,
  `ip_hash`, `idempotency`, `upload`, `task`, `doctor`, `tls`, and value helpers `template`, `email`, `phone`;
- registries and helpers only the binary or a few foundation modules use: `unstable::privacy` (`PersonalDataExport`,
  `RetentionCatalog`), `unstable::search` (recognising a text index in a schema), `unstable::telemetry::propagate`,
  `unstable::response` (`WithStatus`, `problem_type`), `unstable::version` (`Precondition`: `If-Match` or
  `If-None-Match: *` of a command that creates or replaces), `unstable::db::is_transient`,
  `unstable::pagination::text_key_cursor` (with `PageRequest::text_key_after`: lists ordered by an aggregate);
- the rest of `resource`: `unstable::resource` (asking: `ResourceDirectory`; `ResourceEvent`, `BadgeResolver`, `ResourceTree`,
  `RecordLabels`, `RecordHistory`) and the other fields of `Resource` (`public`, `summary`, `locale`, `owner_user_ids`,
  `image`), which nothing in the core reads;
- the non-stable parts of `antispam` and `throttle`: `unstable::antispam` (building a `SpamGuard` by hand, issuing a
  token, replacing the challenge, a content classifier), `Throttle::{check, record, take, purge}` with
  `unstable::throttle::Taken`;
- the non-stable parts of `http`, `access`, `mcp`: `unstable::http` (assembling the app: `build`, `Extras`,
  `AppRouter`, `lint`; download headers, uploads, raw bodies, webhooks), `unstable::access` (permission
  catalog, the `Authenticator` a sign-in module publishes, OAuth access, step-up, sharing), `unstable::mcp`
  (background tools, tool deprecations). Serving the app (`serve`, health routes) is internal (`autoxide_host::http`);
- the non-stable parts of the data paths: hand-written SQL (`unstable::db::SqlQueries` gives every handle `sql(…)`;
  `Sql`, `FromRow`, `QUERY_TIMEOUT`), running migrations (`unstable::migration::Migrator` and its errors), event
  catalog, dispatcher and stream hub (`unstable::event`), job worker, `JobRecord`, `runs`, `backlog` (`unstable::job`).

Every public item of the default build is in [`xtask/stable-surface.txt`](../xtask/stable-surface.txt); anything else
is behind the feature `unstable` or `host` and carries no promise. Promoting an item to stable is a recorded decision. A
[`Manifest`](MODULE_GUIDE.md#declaring-a-module) declares experimental concepts through `Manifest::unstable`.

Using it: turn the feature on for the kernel (and for the testkit, for fakes of experimental contracts such as
`FakeSmsSender`, `FakeWebPushSender`, `MemoryStorage`, `MemoryIdempotencyStore`, `FakeProviderServer`, and
for helpers that take or return `unstable::` types such as `McpClient::new`), then write the `unstable::` path:

```toml
[dependencies]
autoxide-kernel = { version = "…", features = ["unstable"] }

[dev-dependencies]
autoxide-testkit = { version = "…", features = ["unstable"] }
```

```rust
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::TenantDomains;
```

Without the feature these paths, and stable items that take or return experimental types (`Manifest::unstable`, the
`StartContext` getters of experimental registries…), are not compiled. `cargo xtask stable-signatures` checks that no
listed stable item exposes an experimental type or a wrapped-library type (`crates/cli/wrapped-libraries.txt`).

A **module's** tier (`official` / `experimental`, [`docs/MODULES.md`](MODULES.md)) is separate from the kernel API
tiers.

Stable public enums and structs expected to grow are `#[non_exhaustive]` (build structs with their constructor, add a
`_ =>` arm); adding a variant or field to them is not a break. Done today for the module contract (`Stability`,
`SelectionError`, `InactiveModule`, `DormantModule`; `Manifest` has no public fields) and some operations types.

#### Tenant isolation in the Rust API

A module reaches its handed tenant's data through `tenant.db()` and its own control-plane tables through
`ControlPlane`. Anything wider is a named door:

- sweeping every tenant: `ControlPlane::sweep_all_tenants`, and in a job that belongs to no tenant
  `JobContext::sweep_all_tenants` (refused for a one-tenant job). Both take a `CrossTenant` reason the
  module declares (for a job, the job kind's module), counted in `kernel_all_tenant_queries{module}`;
- a data upgrade rewrites every tenant's rows by design, like a migration: `UpgradeContext::sweep_all_tenants`, with a
  `CrossTenant` reason of the upgrade's module (tests load it with `UpgradeContext::declared_by`);
- opening another tenant, the platform tenant, every tenant or the file store that holds the files of all of them:
  `TenantDirectory` (`open_other_tenant`, `platform_tenant`, `every_tenant`,
  `shared_file_store`: feature `unstable`), from `context.kernel::<TenantDirectory>()` or
  `DormantContext::tenants()`;
- the tenant named by the token of a link: `TenantDirectory::resolve_link_token` (stable). It opens whichever tenant the token names, so in power it equals opening a tenant by ID: safe only because the module proves the raw part
  of the token in that tenant before it reads or writes anything else. Check that when reviewing a module that uses it.

A `CrossTenant` reason (`autoxide_kernel::tenancy::CrossTenant`: key `<module>.<reason>` and a sentence) must be
declared in `Manifest::cross_tenant`; an undeclared reason is refused at call time, and every use is counted in
`kernel_cross_tenant_access_total{module, kind}`.

Only the test kit (feature `testing`) may build or change a `TenantContext`, build a `JobContext` (`for_tenant`,
`for_database`; no reason accepted until `declared_by(&manifest)` loads the job's module manifest), or build a
`TenantDirectory` by hand (`autoxide_testkit::tenant_directory`, `TestApp::tenant_directory`: only the given
manifest's reasons). Only the binary and the test kit (feature `host`) may open a database (`Database::connect`), its
raw connections (`read`, `write`, `begin_write`, `begin_snapshot`, `database::statement`) or the database
configuration (`DatabaseConfig::read`, `DatabaseUrl::expose`, `ConfigSource::load` / `get`,
`unstable::config::Config::read`), even with `unstable` on. A module declaring a `Setting` under a kernel name
(`DATABASE_URL`) still reads it: deliberate, and outside this promise. `cargo autoxide check` builds each module alone
(`cargo check --lib`), so using such an item fails even if a workspace turns the feature on for tests.

Sweeping every tenant has one way: `sweep_all_tenants(&REASON)?` on `ControlPlane`, `JobContext` or `UpgradeContext`
(or `TenantDirectory::sweep_database_of` / `every_tenant`), with a reason the module declares;
every kernel handle across tenants names a `kernel.<reason>` too (the kernel's raw-connection clean-ups are covered by
the `tenant-scope` rule instead). Every reason, the kernel's included, is listed in `xtask/cross-tenant-baseline.txt`,
and `cargo xtask check` (rule `cross-tenant`) refuses an undeclared one and the removed free-text form.

**Known limits** (all in the unstable tier): `unstable::tenancy::DatabaseRegistry` and
`DormantContext::tenancy()` hand out the whole tenant registry; `JobContext::database` reaches a raw database. New code uses `TenantDirectory`.

**Not a sandbox.** These rules stop accidental cross-tenant access and make deliberate access visible (named call,
declared reason, metric, list reviewed with every change). A module runs in the server process with its permissions,
so a malicious module can bypass them (read the environment, open its own connection). Run only modules you trust;
running untrusted code in isolation is not supported.

### TypeScript and Python SDKs

`sdk/typescript` and `sdk/python` are generated from `docs/openapi.json`, carry the same version and follow the REST
rules: minor releases add methods and optional fields; a method or type disappears only in a major release.
Deprecated endpoints stay until their sunset date. Python names of types generated for nested objects (e.g.
`ClientConfigResponseAuth`) are not stable: use types named in `docs/openapi.json`, or none.

## What is not covered

May change in any release, including a patch release that fixes a bug:

- **Experimental modules** (off by default): endpoints, tools, events, settings and Rust API may break between minor
  releases; every change in the changelog, manual data steps in the upgrade notes.
- Anything else marked experimental: operations with `"x-stability": "experimental"`, MCP tools with
  `"stability": "experimental"`, features documented as experimental.
- The unstable and internal Rust tiers, and the Rust `api` of every module crate but `autoxide_files::api`,
  `autoxide_notifications::api` and `autoxide_address::api`.
- **Advanced settings** (not in the [stable list](#configuration)).
- Non-public Rust items: `pub(crate)`, private and `#[doc(hidden)]` items, everything in a module crate outside `api`
  and `module(…)`. The sample module `notes` and the `xtask` crate are not part of the contract at all.
- Log lines (format, messages, fields). Metric names and labels follow the changelog but are not frozen.
- Text for people: error `message`s, translations, OpenAPI and MCP descriptions, CLI output without `--json`, `--help`.
- Database tables, columns and indexes, item order where the API promises none, performance figures.

## Supported platforms

What the project builds, tests and fixes bugs for. Outside it Autoxide may work but is untested and may not get fixes.
`autoxide doctor` reports the database version (`database_version`) and warns outside the list; the server still
starts.

### Databases

| Database   | Supported                                            | Tested by the CI                                   |
| ---------- | ---------------------------------------------------- | -------------------------------------------------- |
| PostgreSQL | 19                                                   | 19, on every pull request, every push to `main` and nightly |
| SQLite     | 3.45 or newer                                        | the SQLite bundled in the binary (3.54)           |

- **PostgreSQL.** One major at a time. On an older one, upgrade PostgreSQL first, with
  [`pg_upgrade`](https://www.postgresql.org/docs/19/pgupgrade.html) or dump and restore; it needs nothing from Autoxide.
  `doctor` warns on any other major, and once the
  [PostgreSQL project](https://www.postgresql.org/support/versioning/) stops maintaining this one (November 2031). A
  change of major is announced in the changelog one minor release ahead (while the version is `0.x`, in the release that
  makes it).
- **SQLite.** The build bundles it; only a build linked to the system SQLite can be older, and such a build is not
  tested.
- Managed PostgreSQL and compatible proxies (e.g. PgBouncer in session mode) work when they speak the protocol of a
  supported major; products that only resemble PostgreSQL are not supported.

### Operating systems and CPU architectures

A release is a git tag; you build it ([DEPLOY](DEPLOY.md#building-from-source)).

| Build             | Platforms                                                                    |
| ----------------- | ---------------------------------------------------------------------------- |
| `docker build`    | `linux/amd64`, `linux/arm64` (Debian 13 base, distroless)                    |
| `cargo build`     | any target the [MSRV](#minimum-supported-rust-version-msrv) supports at Rust tier 1 or 2 with `std` |

- Production: Linux. CI builds and tests `x86_64-unknown-linux-gnu` only (the image nightly, on `linux/amd64`); macOS and
  Windows are for development and trying it out.
- A binary needs a glibc at least as new as that of the machine that built it.
- A platform is removed only in a minor release, announced in the changelog one minor release ahead.

## Building from source

### Minimum supported Rust version (MSRV)

The `rust-version` of the workspace `Cargo.toml` (today the release before the toolchain pinned in
`rust-toolchain.toml`).

- The repository builds and its library crates compile with the MSRV; a CI job builds the workspace with exactly that
  version.
- The pinned toolchain (developers, CI, Docker image) is newer and follows stable Rust. The MSRV is raised only when a
  dependency or feature needs it, only in a minor release (never a patch), and listed in the changelog.
- External modules need at least the MSRV; `examples/external-module` uses the same `rust-version` (checked by
  `cargo xtask check`).

### Cargo features

The default build has everything a production server needs. Optional features, none on by default and none part of the
promise (never enable them in an application):

| Crate             | Feature            | What it does                                                     |
| ----------------- | ------------------ | ---------------------------------------------------------------- |
| `autoxide`        | `bench-seed`       | `task <module>.bench_seed` generates sample data for measurements |
| `autoxide-kernel` | `permission-audit` | Test-only: builds routes without the permission layer for audits  |
| module crates     | `testing`          | Test helpers a module shares with `autoxide-testkit`              |
| module crates     | `bench-seed`       | Forwarded from the `autoxide` feature above                      |

Features are additive; a new feature never changes the default build.

### Reproducible builds

Not verified (nothing builds twice and compares), so do not rely on byte-for-byte identity. In place:

- `Cargo.lock` committed, image built `--locked`; toolchain pinned (`rust-toolchain.toml`, Docker `RUST_VERSION`);
  base images pinned by digest.
- In the image build: fixed build directory, `--remap-path-prefix` (no build path in the binary), `SOURCE_DATE_EPOCH`
  (`--build-arg`, default 0) for timestamps.

### Software bill of materials (SBOM)

The image's binary is built with `cargo auditable`, so `cargo audit bin autoxide`, Syft, Trivy or Grype see the exact
Rust crates even though it is stripped. The licence texts of those crates are in the image at
`/usr/share/doc/autoxide/THIRD-PARTY-LICENSES.html`.

## Support

- Supported lines and fix periods (from `1.x`: latest minor every fix; previous minor security fixes for 3 months; last
  minor of the previous major for 6 months): [`SECURITY.md`](../.github/SECURITY.md#supported-versions).
- **Backporting.** Fixed on `main` first. For a supported older line, a maintainer cherry-picks onto `release/X.Y` cut
  from the latest `vX.Y.Z` tag, runs the full gate on both databases, and ships `X.Y.Z+1` with only that fix. A patch
  release never has new features, new required settings or contract changes, so it is safe on its own.
- Database compatibility between versions (upgrade-from version, manual steps) is in each release's changelog.
