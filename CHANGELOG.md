# Changelog

Notable changes to Autoxide. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html): while the version is `0.x`, a
minor release (`0.2.0`) may contain breaking changes, which are always listed under
**Changed** or **Removed**. The HTTP API itself never breaks within `/api/v1`: replaced
endpoints are marked deprecated with a sunset date first.

## [Unreleased]

## [0.21.0] - 2026-11-29

### Added

- OAuth token exchange (RFC 8693) at `POST /api/v1/auth/oauth/token`: a client holding an access token can mint a
  narrower, short-lived token for another agent (`scope` a subset of its own, optional `actor_name`), with no refresh
  token. It shows up as its own approval (`parent_grant_id`, `actor_name`) in the person's list, can be revoked alone,
  and is revoked with the original approval. Authorization server metadata lists the new grant type.
- `autoxide demo` now loads sample data on start, through each module's service: module `menus` contributes a
  website menu `main` (Home, About, Contact) as its sample data (`SampleData`), which also goes to new tenants
  provisioned by a plan with sample data. Running the demo again adds nothing twice. `autoxide serve` never loads
  sample data.
- Fault tests on SQLite and PostgreSQL: a connection lost in the middle of a transaction, a database restart, a full
  disk, and a process killed while running a job, delivering an event, migrating or backing up. The system recovers by
  itself without losing or doubling finished work; the results are in "Fault tests" of `docs/CAPACITY.md`.
- Kernel, for module authors: `http::Upload` reads a request body as a stream and `http::StreamedDownload` sends a
  file back as a stream (with `Content-Disposition`, `ETag`, `Cache-Control`, or 304); `http::Headers` can be taken as
  a handler input; `version::none_match` checks `If-None-Match` on it; `response::Saved<T>` answers 201 when a call
  created something and 200 when it was already there. The test kit gains `TestRequest::chunks` (a body sent in
  pieces, without `Content-Length`). Module `files` now uses only the kernel's layers; its API is unchanged.
- Documentation for front-end developers: a guide to building a web app (`docs/guides/web-app.md`: CORS, the
  client, storing and refreshing tokens safely across tabs, permissions, `ETag` / `If-Match`, retries, uploads,
  the post body format, public pages and their `locale`, which endpoint for which task, and a whole `api.ts`), a
  "Calling the API from a browser (CORS)" section in Getting started, a table of common error codes and what an app
  should do with each (both kinds of `429`), and how public answers are cached and how to see a post you just
  published.
- TypeScript SDK: `requestWithHeaders` gives an answer together with its status, `ETag` and headers, and the new
  `ifMatch` option sends `If-Match`. The new `refresh` option of `createClient` refreshes the access token when a
  request gets `401 auth.token_expired` and sends the request once more; requests that fail together share one
  refresh, since a refresh token works once. Existing calls are unchanged.
- TypeScript SDK: `ifMatch` and `ifNoneMatch` accept `undefined`, and the SDK compiles in projects that turn on
  `exactOptionalPropertyTypes` (CI now checks it).
- Kernel, for module authors: `db::Update::adjust` works on `i32` columns too (counters of attempts, strikes),
  bounded by the column type, so adding past `i32::MAX` changes no row on both databases;
  `response::Accepted<T>` answers `202 Accepted` with `{"data": …}`; `UpgradeContext::all_tenants(reason)` gives a
  data upgrade `db` handles over every tenant of the database it upgrades. Test kit: `Reply` queues an answer of
  `FakeProviderServer` with extra headers and a delay (`server.reply_with(…)`).
- Kernel, for module authors: `http::NoStore<T>` wraps a response that carries a secret shown once (a new API key, a
  signing secret) with `Cache-Control: no-store`, so proxies do not keep it and the idempotency layer does not store
  it; `JobContext::all_tenants(reason)` gives a job of the whole database (a cleanup schedule) `db` handles that sweep
  the rows of every tenant on that database, counted in `kernel_all_tenant_queries{module}` like
  `ControlPlane::all_tenants`.
- Kernel `time`: new types `Duration` (signed, microsecond precision; `from_secs`/`from_mins`/`from_hours`/
  `from_days`/`from_millis`, `as_secs`/`as_millis`…, no `serde`), `TimeZone` (IANA, `TimeZone::get`),
  `TimeOfDay` (`parse_hm`), `Weekday` and `DateTime` (local wall-clock time), so modules no longer need `jiff`.
  `Timestamp + Duration` / `- Duration` never panic (they clamp at `Timestamp::MIN`/`MAX`; `checked_add`/
  `checked_sub` return `None` on overflow), `Timestamp::since` gives a `Duration`, `Timestamp::to_local` and
  `TimeZone::to_timestamp` convert between instants and local time, `Date::day_of_week` and `Date::at` complete
  the calendar. `date_in`, `to_rfc3339_in`, `in_zone` and `Date::start_of_day_in` accept either zone type, and
  `OneTimeTokens::issue` accepts either duration type. The re-export `time::SignedDuration` and the functions
  `time::zone`, `time::from_local`, `time::parse_clock` still work and will be deprecated once no module in the
  repository uses them.
  On that old path, `checked_add`/`checked_sub` with a `jiff::SignedDuration` now drop anything below a microsecond
  (timestamps the program makes are already microsecond-precise). A new `cargo xtask check` rule, `time-legacy`,
  counts the remaining uses of the old paths in `xtask/time-legacy-baseline.txt` (may only shrink).
- Module `compliance`: identity profiles keep the seller items of Vietnam's Decree 248/2026 Article 18 (date of birth,
  head office, legal representative, issuing country and end date of the document); a reviewer records them with
  `PUT /api/v1/compliance/kyc/profiles/{id}/details`. From 2027-01-01 (rule `kyc.required_activities` version 2) a
  seller missing one cannot sell (`compliance.kyc_required`, `profile_status` `incomplete`, `missing`); a passport must
  stay valid 6 months after the verification; a profile never stays verified past its document's end date.
  **Upgrade note:** on a marketplace, from 2027-01-01 the daily sweep pauses goods of sellers verified earlier whose
  profile lacks these items. No bundled eKYC provider returns them yet: have a reviewer record them before that date
  (list profiles with `GET /api/v1/compliance/kyc/profiles?status=verified` and check the new fields). Recording them
  emits `compliance.kyc_details_recorded` (field names only).
- Module `catalog`: on a marketplace, goods of a seller whose verification expired or was revoked go `inactive`; a
  daily job `catalog.seller_kyc_sweep` and a branch move check sellers again (a tenant that became a marketplace, a
  rule that started to apply).
- Module `compliance`: data subject requests get `fulfil_due_at`, the deadline to carry them out by kind (rule
  `privacy.subject_requests` version 3, calendar days); `overdue` now means still `received` past `due_at`, or not
  done past `fulfil_due_at`.
- Module `tax`: pack `vn` version 4 after Decree 68/2026 (household business thresholds: no VAT or PIT up to 500
  million VND a year, e-invoices not mandatory under it); `TaxEngine::invoice_advice` says which invoice a sale needs.
- `GET /llms-full.txt`: `/llms.txt` plus every endpoint (permission, whether an AI agent's call waits for approval) and
  every MCP tool, in one text for agents. `GET /.well-known/api-catalog` (RFC 9727) links the OpenAPI document, the
  overview, the API reference, health and the MCP endpoint. `docs/arazzo.json` describes multi-step workflows (agent
  key, a command waiting for approval, handing a narrower token to a sub-agent) in Arazzo 1.0.1.
- `cargo xtask check` has a `migration-safety` rule: a migration not released yet may not drop or rename a table or
  column, or add a NOT NULL column without a default, unless the line is marked
  `// migration-safety: <why>` as the contract step of an expand–contract change.
- Rust API for modules: a module can declare itself with `Module::manifest` (a `Manifest` built with one function
  per concept: migrations, records, permissions, events, translations, limits…; experimental concepts under
  `Manifest::unstable`) and register its routes, MCP tools, subscriptions, jobs, tasks and checks on `StartContext`
  in `start` (`subscribe`, `routes`, `tools`, `job`…). `StartContext::kernel::<H>()` hands out any kernel handle
  (`Outbox`, `SyncLog`, `EntitlementsHandle`…). The old `Module` functions keep working; the sample module `notes`
  shows the new way.
- `docs/CAPACITY.md`: how much one server carries on SQLite and PostgreSQL, when to move to PostgreSQL, tenants per
  server and suggested setups. A new test runs three servers (separate connection pools, workers and event
  dispatchers) on one database, on SQLite and PostgreSQL: migrations, jobs, schedules and per-subscriber event
  deliveries each happen exactly as often as they should.
- `cargo xtask new-module --minimal <module>` generates the smallest module that runs (one public endpoint, no
  table, under 50 lines) from `examples/external-module/hello`, which every build compiles and tests. New guides
  "Your first module" and "Module recipes" (add a field, a list, a permission, a background job, an MCP tool) in
  English and Vietnamese.
- `cargo xtask check-module` finds the module name in `Manifest::new(…)` too, so modules written with the manifest
  contract can be checked.
- OpenAPI document: version 3.2.0; `info.license` (SPDX `MIT OR Apache-2.0`); an `apiKey` security scheme listed next to
  `bearer` on every operation an API key may call (operations that need a person signed in with a password list only
  `bearer`); the shared error response is `components.responses.Problem`; the signed event POST sent to webhook
  endpoints is described under `webhooks` (schema `WebhookEvent`).
- Supported platforms are now a stated commitment ("Supported platforms" in `docs/COMPATIBILITY.md`): PostgreSQL 16, 17
  and 18 (majors still maintained upstream), SQLite 3.45 or newer, the image for `linux/amd64` and `linux/arm64`, and the
  Linux, macOS and Windows binaries. `autoxide doctor` has a new check `database_version` that warns when the database
  runs a version outside that list or past its upstream end of life.
- Kernel: `Database::server_version()` returns the version the database server reports (PostgreSQL
  `server_version_num`, SQLite `sqlite_version()`).
- HTTP: responses carry `RateLimit-Policy` and `RateLimit` (draft-ietf-httpapi-ratelimit-headers-12): policy
  `address` on every counted response, `api-key` and `tenant` on their 429. The OpenAPI document declares a 429
  response (shared `components.responses.TooManyRequests`, with `Retry-After` and both headers) on every operation
  except health checks.
- `docs/DEPLOY.md` has recovery objectives (RPO and RTO) for each way to deploy, and the restore steps for
  multi-tenant mode now use `backup --all` and `restore --placement`. A new restore drill in the test suite loses a
  tenant's own database and own file storage and brings both back with `restore --placement`, on SQLite and
  PostgreSQL.
- Kernel, for module authors:
  - `RelocateTable` gains `copy_into` / `clean_from`, which take `db::AllTenantsTx` instead of the database library's
    transaction. A table that still implements the old `copy` / `clean` keeps working.
  - `RelocationContext::source_snapshot` reads the source tenant during a split or merge.
  - `db::Snapshot` (`TenantDb::begin_snapshot`, `AllTenants::begin_snapshot`) is a read-only view of the database as
    of one moment.
  - `ControlPlane::all_tenants_in` reaches every tenant of a placement's own database.
  - `TenantDb::write_with_retry` reruns a write transaction after a passing conflict.
  - `time::TimeUnit` with `Timestamp::truncate_to` replaces `truncate(jiff::Unit)`.
- Rust API for modules: `Routes::webhook::<T>(Webhook::new(…).header(…))` declares a request the module sends out
  (body type `T` with `#[derive(Schema)]`); it appears in the OpenAPI document's `webhooks` section.
- Kernel: one settings system for both scopes, `tenancy::SettingSystem` (`context.require::<SettingSystem>()`).
  Per-node settings inherited down the organization tree are read through it with a per-tenant cache
  (`effective`, `effective_all`; a cache hit runs no query, a write on this server clears it at once), and modules
  register save-time cross-checks over keys of either scope (`SettingRule`, `SettingsView`): saving a value that
  breaks a rule answers 422 `validation_failed` naming what to fix. A key may live in one scope only. The
  `organizations` module plugs its values in (`OrgSettingStore`), so every `OrgDirectory::setting` read is cached.
- Setting `AUTOXIDE_SOURCE_TIMEOUT_MS` (50 to 60000): how long one module source may take in the work inbox,
  global search, summary, setup steps and open-by-code before it is skipped and listed in `incomplete`. Unset
  keeps the old limit (300 ms; 1500 ms in debug builds). `TestApp` sets it to 60000 unless the test sets it.
- Rust API for modules: `StartContext::contribute::<dyn Trait>(…)` is now the one way to plug into the kernel's
  extension points — initial and sample data for new tenants (`TenantSeed`, the new `tenancy::SampleData`), sandbox
  copy (`SandboxCopy`), personal data (`PersonalData`), work inbox, search, summary metrics, list exports, bulk
  actions, code resolvers, setup steps, connection probes, references and the posting verifier. The older
  registration functions (`personal_data`, `work_source`…) and getters (`outbox()`, `sync_log()`…) keep working; new
  code uses `contribute` and `StartContext::kernel::<H>()`. The sample module `notes` shows the new way.
- Test kit: `autoxide_testkit::http::{StatusCode, Method}` and `TestResponse::status_code()` /
  `McpClientError::status_code()`, so a module's tests no longer need `axum` or `http` in
  `[dev-dependencies]`; `autoxide_testkit::http::Client` sends requests straight to a kernel router for
  benchmarks. `TestApp::request` takes `impl Into<Method>` (the `http` crate's `Method` still works);
  `TestResponse::status()` keeps returning the `http` type until 1.0. Breaking (Rust): a method name
  parsed inline (`app.request(name.parse().unwrap(), …)`) needs `Method::from_name(name)`.
- `autoxide upgrade` upgrades the main database and every tenant database in one step. It checks
  the upgrade is possible: the oldest release it upgrades from, and the manual steps to confirm with
  `--confirm`. It backs up every database and its files before the first migration
  (`--backup-dir`, or `--no-backup`), migrates, runs the `doctor` checks, and prints a report with
  the way back (`--json` for scripts; `--dry-run` changes nothing). Exit code 3 means some tenant
  databases are left behind.
- The changelog has an **Upgrade notes** section, printed first, for what an operator must do when upgrading
  (fragments `changelog.d/<name>.upgrade.md`).
- Kernel: `Setting::renamed_from(old)` renames a setting without breaking an existing `.env`. The old name is still
  read when the new one is not set, with a warning: `autoxide serve` logs it, `autoxide doctor` reports
  `renamed_settings`, and `autoxide config` shows it. `SettingValue::rename_warning` gives the text.
- Kernel, for connector authors: `http::Headers` carries a webhook's headers as plain text, and the payment traits
  `PaymentGateway` and `BankFeed` gain `verify_signed(tenant, &Headers, body)`. Implement that one; the old
  `verify_webhook(&axum::http::HeaderMap)` still works and, by default, calls `verify_signed`, so existing connectors
  keep working unchanged. Modules `sepay` and `momo` now use only the kernel's layers and no longer depend on `axum`,
  `jiff` or `async-trait`.
- `cargo xtask doctor` also reports whether the optional PostgreSQL for tests (`TEST_DATABASE_URL` or
  `GATE_POSTGRES_URL`) answers, and the free disk space (about 20 GiB for a full build with tests), with how to fix
  each. CONTRIBUTING points new contributors to it.

### Changed

- Kernel `db`: `Find::page_by(sort, sort_of, id, request)` pages a list ordered by a NOT NULL column (code, name,
  position, time) then by ID, with the same keyset cursor as `fetch_page_by`; the sealed trait `db::SortKey` names
  the column types it accepts (text, whole numbers, `Timestamp`), so a nullable sort column does not compile.
- Kernel `http`: `PublicCache<T>` wraps a result of a public read with `Cache-Control: public, max-age=…` and an
  optional `ETag`, without naming `axum` in module code.
- Test kit: `autoxide_testkit::control_plane(database, module)` gives the control-plane handle a module gets at
  start, for tests that build a service by hand.
- Module `address` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`);
  it no longer depends on `axum`, `sea-orm`, `utoipa`, `validator` or `async-trait`. Behaviour, error codes and the
  OpenAPI document are unchanged.
- Guide "Common Rust compiler errors": two more entries (missing `derive(Record)` / trait bound, lifetimes), EN + VI.
- Module `audit` now uses only the kernel's layers (no SeaORM, `axum`, `utoipa`, `validator`, `jiff` or
  `async-trait`). The audit log, its hash chains, `autoxide doctor`'s chain check, tenant split and merge, the API
  and the MCP tools behave as before.
- Modules `idempotency`, `esms` and `einvoice_sepay` use only the kernel's layers (module manifest, `db` records, kernel
  `async_trait`) and no longer depend on `sea-orm`, `jiff`, `async-trait`, `axum` or `utoipa`. Behaviour, error codes
  and the API are unchanged.
- Modules `mail`, `ai` and `webhooks` use only the kernel's layers (module manifest, `db` records, `#[endpoint]`
  routes, kernel responses) and no longer depend on `sea-orm`, `jiff`, `async-trait`, `axum`, `utoipa` or
  `validator`. Behaviour, error codes and the API are unchanged.
- Module `comments` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`,
  `time::Duration`); it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `validator` or `async-trait`.
  Behaviour, error codes, the OpenAPI document and the schema are unchanged.
- Kernel `db`: `Find::page_tiers` (ranked tiers, same cursor as `fetch_page_tiers`), `Find::page_keyed` (page by a
  UUIDv7 column other than `id`, also a nullable one filled on every row), integer arithmetic on `i32` columns,
  `bench_seed::insert_records` for records.
- Kernel `http`: `Routes::allowed_while_read_only()`, `BodyLimit::post`/`put`/`patch`; `version::MaybeTagged`
  sends `ETag` only when the record has a version.
- Rust API for modules: `StartContext::contribute` rejects a concrete type at start (a call without
  `::<dyn Trait>` was silently lost); a module that adds a relocation switch hook both with `Relocation::on_switch`
  and with `contribute::<dyn SwitchHook>` fails at start. Contributed switch hooks run after `on_switch` hooks.
- Kernel (Rust): more functions take `&impl autoxide_kernel::db::Executor` instead of a SeaORM `ConnectionTrait`,
  so a `db` handle can be passed directly: `JobQueue::enqueue` / `enqueue_database`, `job::runs::track` /
  `progress` / `set_result`, every `OrgTree` and `DirectUploads` function, `SearchIndex::enqueue`,
  `Distribution::publish`, `custom_fields::write_index`, `numbering::next` / `current`, `Checked::claim` and `SpamGuard::purge_nonces` (antispam).
  Existing callers compile unchanged.
- Kernel (Rust): functions that read or write alongside a module — `Outbox::record`, `SyncLog::changed` /
  `deleted`, `Principal::check` / `require_at` / `require_write_at` / `reaches`, and
  `OneTimeTokens` — now take `&impl autoxide_kernel::db::Executor` instead of a SeaORM `ConnectionTrait`.
  Every handle of `db` (`tenant.db().read()`, `begin_write()`) and every connection of the old path is an
  `Executor`, so existing code compiles unchanged.
- HTTP: a compressed response's strong `ETag` names its encoding (`"…-gzip"`, `"…-br"`, RFC 9110 §8.8.3);
  `If-Match` and `If-None-Match` read it as the same version, and a `304` returns the `ETag` the client sent.
  `If-Match` accepts a list (several values or header lines), compared with the newest version listed; before, a
  list always answered `412`.
- Events: a subscribing module that fails, panics or times out no longer holds up the modules
  subscribed after it. Every module receives the event in the same pass; only the failing module is
  retried, with its own backoff and its own dead-letter entry in the new `kernel_event_deliveries`
  table (account deletion events still retry every hour until they succeed). Events waiting for a
  retry when you upgrade are delivered to every subscriber again; subscribers already accept a
  repeated event. `events_pending` and `events_dead` now also count those per-module retries.
- Module `forms` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`);
  it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `utoipa-axum`, `validator` or `async-trait`.
  Behaviour, error codes, the OpenAPI document and the schema are unchanged.
- Kernel `http`: `JsonSchema` (a schema written as JSON for `#[schema(schema_with = …)]`, without naming
  `utoipa`).
- **Breaking (API):** giving a role beyond your own rights now answers `403` with code
  `auth.role_beyond_you` (as taking one away already did) instead of `422 validation_failed`, on
  `PUT /api/v1/auth/users/{id}/memberships`, `POST /api/v1/auth/invitations`,
  `POST /api/v1/auth/scim/group-mappings` and the default role of `POST` / `PATCH
  /api/v1/auth/oidc-providers…`, and on the MCP tools `set_memberships`, `create_invitation`,
  `create_oidc_provider` and `update_oidc_provider`. The field error `more_than_you_have` (with
  `role`, `role_id`, `org_id`) stays in `errors`. Other input errors still answer `422` first.
- `PUT /api/v1/auth/guardrails/{tenant_id}` documents that widening a guardrail does not bring back
  a ban the tenant below lifted while the permission was outside it.
- Kernel (Rust): `#[derive(Validate)]` of the kernel implements `autoxide_kernel::http::Validate` directly and runs
  the kernel's own checks (`length`, `range`, `email`, `url`, `nested`) instead of generating `validator` code. Errors
  are unchanged (same fields, codes, parameters and messages). Breaking (Rust): a type with the kernel's derive no
  longer implements `validator::Validate`, so it cannot be `#[validate(nested)]` inside a struct that still derives
  `validator::Validate` — derive the kernel's `Validate` on the outer struct too.
- Compatibility policy: a new major version of a library under the core (`sea-orm`, `axum`, `utoipa`,
  `validator`, `jiff`…) no longer makes a major release of Autoxide. Modules reach those libraries
  through the kernel's layers (`db`, `http`, `migration`, `time`), and only the vocabulary libraries
  (`serde`, `serde_json`, `uuid`, `tokio`, `tracing`, `futures-core`, `bytes`) are part of the module
  contract (`docs/COMPATIBILITY.md`, `docs/MODULE_GUIDE.md`).
- Module `media` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`,
  `time::Duration`); it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `utoipa-axum`, `validator` or
  `async-trait` (the `avif` feature still builds AVIF copies). Behaviour, error codes, the OpenAPI document and the
  schema are unchanged.
- Kernel `http::StreamedDownload` can also answer a byte range: `range` (`206` with `Content-Range`),
  `range_not_satisfiable` (`416` with `Content-Range: bytes */size`) and `accept_ranges`; show the file in the
  browser with `inline`; answer `HEAD` without reading the content with `headers_only`; and `not_modified` now
  carries `etag` and `cache_control`.
- Rust API (breaking before 1.0): `module::Stability`, `module::SelectionError`, `module::InactiveModule` and
  `module::DormantModule` are `#[non_exhaustive]`; add a `_ =>` arm when matching the enums. `Module::name` now has
  a default (the manifest's name).
- Tracing: spans follow the OpenTelemetry semantic conventions — requests named `<METHOD> <route>` with
  `http.request.method` and `error.type` on 5xx, jobs and event deliveries `process <kind>` with `messaging.*`,
  provider calls as client spans with `server.address`; the resource carries `service.version`. Outgoing calls
  (providers, AI, S3, OIDC / OAuth metadata, webhooks) carry `traceparent`. New kernel API
  `telemetry::propagate` / `telemetry::inject`.
- Events `automations.run_failed`, `compliance.website_updated` and `compliance.website_status_changed` carry
  `org_id`, so automation rules of a child unit receive them for their own branch.
- Testkit: `FakeDns::hold` holds DNS lookups until released, to test what happens between a domain's DNS
  check and its write.
- Module `auth`: editing a role that removes or narrows a permission, or adds a ban, now needs that permission as
  widely as when giving it (`auth.permission_beyond_you`); a role banning a permission outside the tenant's
  guardrail can be taken away by anyone who can take away the role.
- Kernel: `Principal::in_tenant` moves grants held at the previous tenant's root to the new tenant's root, and
  `require_at_root` no longer treats the default tenant's root as the root of every tenant. New
  `Principal::outside_guardrail`. `Entitlements::confirm` without a hold returns the stable code
  `limit_hold_missing` (409) instead of an internal error.
- Before 1.0, `cargo xtask api-diff` reports breaking changes to `/api/v1` and the MCP tools (log, CI job summary, warning) instead of failing the gate; it blocks again by itself once the workspace version reaches `1.0.0`. The CI Docker image build no longer runs on every pull request, only on those touching the Dockerfile, compose files or the image release workflows (it still runs on every push to `main`).
- `compose.quickstart.yml` declares the container health check (`autoxide healthcheck`) like `compose.yml`, so it can
  be seen and tuned; behaviour is unchanged (the image already had the same `HEALTHCHECK`).
- `menus.default_locale` and `content.default_locale` must be one of the tenant's languages (`menus.locales` /
  `content.locales`, or the server's list when unset) when saved, and those lists must keep a set default:
  422 instead of being skipped when used. To change the language set, remove the default, change the list, then
  set the default again. Values stored before keep the old fallback.
- Kernel: `EntitlementsHandle::count_request` and `request_quota_wait` take a `tenancy::SignedInTenant`, built only
  from an authenticated `Principal` (`SignedInTenant::of`), instead of a `TenantId`: a tenant named by an
  unauthenticated request (`Autoxide-Tenant`, `Host`) cannot be passed to the plan quota by mistake.
- A database migrated by a newer Autoxide than the running binary now fails with its own error,
  `kernel.database_newer`, naming the module and the migrations this binary does not know and how to
  fix it (run the newer binary, or `autoxide rollback --to <this version>` with it); `autoxide serve`
  and `autoxide doctor` report it that way instead of as a broken migration. Kernel:
  `MigrationError::database_newer` returns the new `migration::DatabaseNewer`.

### Deprecated

- `RelocateTable::copy` and `RelocateTable::clean` (which take the database library's transaction) are deprecated:
  implement `copy_into` and `clean_from`, which take `db::AllTenantsTx`. A table that still implements only the old
  methods keeps working until they are removed in a later minor release.

### Removed

- Rust API: `autoxide_kernel::logging`, `autoxide_kernel::metrics`, `autoxide_kernel::telemetry::TraceExport` /
  `TelemetryError` and `autoxide_kernel::http::metrics_routes` moved to the new internal crate `autoxide-host`
  (`autoxide_host::logging`, `autoxide_host::metrics::{Metrics, routes}`, `autoxide_host::telemetry`). Only the
  `autoxide` binary used them; modules keep logging with `tracing` and recording with `metrics`.
  `autoxide_kernel::telemetry::remote_context` stays in the kernel. Modules no longer compile the OTLP exporter,
  the Prometheus recorder or the log formatter.
- Rust API: `TenantContext::legacy_default` (deprecated since step 33, no callers); use
  `TenantContext::default_on` or the tenant of the request, job or event.

### Fixed

- Module `shipping`: weights, dimensions and quantities sent for a quote, a shipment or its parcels have a ceiling
  (10,000,000 g and 10,000,000 mm per item, as `catalog`; 1,000 tonnes per shipment, `api::MAX_PARCEL_WEIGHT_GRAMS`).
  Values over it answer 422 (field errors, or `shipping.load_too_large`) instead of fees and weights silently capped
  at the largest number; a rate tier whose fee overflows answers `money.overflow`. The GHN connector refuses parcels
  over the same ceiling with `ghn.parcel_too_large` instead of sending a saturated weight.
- Module `orders`: a payment the ledger reports in another currency than its order is not counted; the event keeps
  the code `orders.payment_received_currency_mismatch` (then goes to the dead-letter queue), the error is logged with
  the order and payment, and `orders_payment_currency_mismatch_total` counts it. `docs/MONEY.md` says how to refund it.
  Counter payments now always carry their currency inside the service, so a new caller cannot skip the
  `orders.payment_currency_mismatch` check.
- Module `inventory`: order events refused by stock are counted in `inventory_order_event_unapplied_total{event}`;
  goods delivered after staff released their reservation log a warning and count
  `inventory_delivery_after_manual_release_total`. New alerts `AutoxideStockNotIssued` and
  `AutoxidePaymentCurrencyMismatch` in `deploy/prometheus/autoxide-alerts.yml`; `docs/INVENTORY.md` has a
  reconciliation guide, including orders delivered before 0.20.0.
- `content`: public text search now always keeps read connections free on a small read pool. A read pool of 2 or 3
  connections allows one public search at a time (suggestions then leave out posts and pages) instead of taking the
  whole pool; a pool of 1 allows one search. The server logs once per database when it lowers
  `AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY` to fit the read pool.
- Kernel: `Database::read_pool_size()` and `TenantContext::read_pool_size()` (added with public word search) give the
  most connections of the database's read pool, so a module can keep its own concurrent reads below it; they return
  `0` instead of panicking for a value that holds no pool.
- The sign-in guide said two-step sign-in answers a `challenge_id`; it answers an `mfa_token` (`challenge_id` is
  for signing in with a phone number). It now also says a TOTP code is accepted only once.
- The mobile guide said to upload through `POST /api/v1/media` as a multipart form; the endpoint takes the file
  itself as the body (a multipart form is refused with `415`).
- Module `orders`: order, POS sale, return and warranty claim numbers take the year in the seller's time zone (the
  tax date), not UTC — a sale at 00:30 on 1 January in Vietnam is numbered in the new year.
- Module `orders`: the invoice of an order follows the tax data of the seller — a household business gets a sales
  invoice instead of a VAT invoice (unless the seller set `orders.invoice_kind` itself), and none is issued
  automatically when the law does not require one — an invoice the buyer asks for is still issued.
- Module `compliance`: a `kyc.required_activities` rule body that is not JSON makes the identity gate fail instead of
  letting everyone through.
- Module `catalog`: a failure to read the branch chain when checking a seller's identity is reported instead of being
  ignored.
- Module `auth`: the `auth.members` plan limit no longer drifts when two role changes for the same person run at the
  same time (one removing every role, one adding); after a change the slot follows whether the person really holds a
  role.
- First-run polish from a newcomer's walkthrough of 0.20.0: `autoxide demo` checks the port before it prints the
  password or creates anything, and the error says how to pick another one; its banner shows the full path of the
  database and prints `127.0.0.1` in Docker too. `/api/docs` while the reference is off answers a Problem with the
  stable code `api_docs_disabled` and names `AUTOXIDE_HTTP_API_DOCS=true`. A JSON body with a missing field names it
  ("the required field `password` is missing") instead of repeating serde's sentence (the code stays `invalid_body`).
  An unknown permission name points to `GET /api/v1/auth/permissions`. The warning for a missing
  `AUTOXIDE_AUTH_TOKEN_SECRET` says what breaks and how to set it.
- Release archives now include `README.vi.md`, which `README.md` links to. Docs: how to read the result of
  `gh attestation verify`, the ready-made binary path in `docs/DEPLOY.md`, `AUTOXIDE_HTTP_API_DOCS=true` for
  `/api/docs`, and a first create-and-list request in `docs/GETTING-STARTED.md`.
- `autoxide-testkit`: a single-tenant `TestApp` now builds its database registry from the configuration it
  read, like the real binary, so `AUTOXIDE_TENANCY_*` settings set with `TestAppBuilder::setting` take effect
  (they were silently ignored outside `multi()`; e.g. `AUTOXIDE_TENANCY_CACHE_SECONDS` stayed at 10 seconds).

### Security

- AI agents (API keys of kind `agent`, MCP / OAuth clients) now wait for a person's approval (`202`, `x-approval:
  "agent"`) before every `DELETE` and every command that touches money or cannot be undone: refunds, payouts, issuing
  or cancelling e-invoices, sending newsletter campaigns, erasing or moving tenants, voiding gift cards, closing ledger
  periods, every way of granting access (assigning roles or memberships, editing a role's permissions, inviting
  people with roles, SCIM group mappings and member approvals, delegations, support grants, raising a child tenant's
  ceiling, setting an account's first password), manual ledger entries,
  promoting a sandbox, and more. The matching MCP tools answer `approval_required`. A command that needs no permission is approved
  by the agent's owner. `docs/mcp-tools.json` now shows `requires_approval_for_agent` truthfully. New gate rules
  `api-approval` and `mcp-approval` keep new endpoints and tools covered.
- Tenant settings (`PUT` / `DELETE /api/v1/kernel/settings/{name}`, tools `kernel.set_setting` and
  `kernel.delete_setting`) need `kernel.settings.manage` held at the tenant's root unit: a role held at a branch, or an
  API key bound to a branch, now gets `403 org_out_of_scope` instead of changing settings such as
  `kernel.business_model` for the whole tenant.
- Module `auth`: lifting a ban (taking away a role that bans a permission, or removing a ban from a role) needs that
  permission for the whole tenant, not just its name at some unit; deleting, locking or changing the email of another
  account (and revoking their API keys) needs covering each of their permissions at its unit and depth, not only by
  name (`auth.target_has_more_permissions` otherwise).
  An API key bound to a branch can therefore no longer lock, change the email of, or revoke the keys of a staff
  member who holds a permission that is not scoped to units (such grants cover the whole tenant), even in the same
  branch; do that from the root unit.
- Module `compliance`: the `return_url` of an identity verification session must be on one of the tenant's
  own addresses — `https://` on a verified domain, or an origin listed in the new tenant setting
  `compliance.kyc.return_origins`; any other address answers 422 (`compliance.return_url_not_allowed` on the
  `return_url` field). **Action needed:** list your site's origin before sending `return_url` (L-11). A module
  starting a check through `KycGate` (such as `plans` sign-up with `AUTOXIDE_PLANS_SIGNUP_RETURN_URL`) is trusted
  with its own server-configured address and is not affected.
- Module `automations`: a rule saved by a signed-in person or a credential never runs with a wider scope
  than at saving time — a later wider grant (another unit, the whole tenant) no longer reaches the rule.
- Events: `auth.access_revoked` is never dropped after repeated delivery failures; it is retried hourly
  like account deletion, so automation rules of a taken-over account always pause.
- Event WebSocket (`GET /api/v1/kernel/events/ws`): a browser page whose `Origin` is neither in
  `AUTOXIDE_HTTP_CORS_ORIGINS` nor a verified tenant domain gets 403 `kernel.ws_origin_not_allowed`.
  **Action needed:** a web interface served from a different host than the API must list its origin in
  `AUTOXIDE_HTTP_CORS_ORIGINS` to keep opening the WebSocket.
- Requests with random `Host` values no longer evict real tenant domains from the server's cache: the website
  of a `Host` is looked up in the snapshot of verified domains.
- SCIM: a group's rules give a role only if the account's voucher — the person whose SCIM token
  created or claimed it, last changed its email through SCIM, or approved it — can give it too;
  otherwise the person waits for approval. A sync no longer revokes old access and raises the
  account by itself: approving does, in one transaction, and makes the approver the voucher (check
  the account's email first). This closes the case where a low-rights token created an account with
  its own email and an administrator's token later raised it (a password reset to that email gave
  the attacker the raised account). Roles are also only added for group memberships still present,
  unchanged, when the roles are written.
- SCIM: approving a group member (`POST /api/v1/auth/scim/groups/{id}/members/{user_id}/approve`)
  now requires the account's email as the approver saw it (`{"email": "…"}`); a changed email answers
  `409 auth.scim_member_email_changed`. An existing account that SCIM claims by its email has no
  voucher, so new roles from SCIM wait for approval, and approving revokes its old password,
  sessions and API keys. Roles are only added while the group's rule still exists.
- SCIM: a group's mapping rules give their roles only to members whose SCIM token (its creator, as
  of now) could give them; the others wait for approval. `POST /api/v1/auth/scim/group-mappings`
  lists them in `waiting_user_ids`, and `POST
  /api/v1/auth/scim/groups/{id}/members/{user_id}/approve` approves one. A low-rights token can no
  longer add people to a group without rules and have an administrator's rule raise them. Members
  added before this release wait too for rules added from now on (roles already given stay).
- SCIM: when a sync raises an account above the person whose SCIM token created it, every old way
  into the account (password, sessions, API keys, passkeys, two-factor setup, sign-in links,
  external sign-in links) is revoked first, as when SCIM changes its email. A change of the account's
  email or link during the sync makes the sync start over (`409 auth.scim_link_changed` if it keeps
  changing). **Upgrading:** accounts linked before this release (creator unknown), or created by a
  token whose creator has since left or lost rights, lose their old ways in the first time SCIM gives
  them a new role; they sign in through the identity provider or reset their password.
- Kernel `db`: every statement a tenant handle (`tenant.db()`) runs is checked before it reaches the database, on
  SQLite and Postgres. Each use of a tenant table (every table with a `tenant_id` column that is not a declared
  control-plane table) — each `FROM` / `JOIN`, subquery, `UNION` branch, self-join side — needs its own
  `tenant_id = <the handle's tenant>`; an `INSERT` needs the tenant's `tenant_id`, and `ON CONFLICT … DO UPDATE`
  a tenant filter on the update. A refused statement never runs: `internal_error`, logged with the table name,
  counted in `kernel_tenant_guard_blocked_total`. This covers the query builder, hand-written `handle.sql(…)`
  (a `:tenant` that only sits in a comment no longer passes) and SeaORM statements run on a tenant handle.

### Breaking (Rust)

- `autoxide-kernel` — enum marked #[non_exhaustive] (`enum_marked_non_exhaustive`)
- `autoxide-kernel` — pub fn removed or renamed (`function_missing`)
- `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`)
- `autoxide-kernel` — method now requires a different number of generic type parameters (`method_requires_different_generic_type_params`)
- `autoxide-kernel` — pub module removed or renamed (`module_missing`)
- `autoxide-kernel` — struct marked #[non_exhaustive] (`struct_marked_non_exhaustive`)
- `autoxide-kernel` — pub struct removed or renamed (`struct_missing`)
- `autoxide-kernel` — trait method #[deprecated] added (`trait_method_marked_deprecated`)

## [0.20.0] - 2026-11-27

### Added

- Kernel `db` layer: `within(limit)` runs a read with a time limit, on a query built with `find` (with `all`,
  `one`, `count`, `exists`, `select` and `page`) or on hand-written SQL (`Sql::within`). The database stops the query when it runs past the limit or when
  the caller stops waiting (PostgreSQL `statement_timeout` and `pg_cancel_backend`, SQLite interrupt), and the read
  fails with `503 db.query_timeout` (`db::is_query_timeout`). Waiting for a pool connection counts toward the
  limit. `Database::read_pool_size()` gives the size of the read pool.
- `autoxide demo`: try Autoxide in one command, with no setup. It creates a folder, a SQLite database, random
  secrets and an administrator whose password is printed on screen, loads the reference data and serves the API
  with its reference page at `/api/docs`. Also `docker run --rm -it -p 127.0.0.1:8080:8080
  ghcr.io/thuongtamduy/autoxide:latest demo`. See `docs/GETTING-STARTED.md`.
- Release pages now carry binaries for macOS (arm64, x86_64) and Windows (x86_64) next to the Linux ones; they are
  not signed with an Apple or Microsoft certificate yet (`docs/GETTING-STARTED.md` says how to open them).
- `cargo xtask doctor` checks that a developer's machine has the tools the repository needs, with one install command
  for each missing one; every violation of `cargo xtask check` / `check-module` now prints a `how to fix:` line.
- A `.devcontainer/` for Codespaces and VS Code, an English `AGENTS.md` for people and agents outside the project,
  and rules for Cursor (`.cursor/rules`) and Copilot (`.github/copilot-instructions.md`).
- `autoxide demo` always uses its own SQLite file and ignores `DATABASE_URL` from the environment and `.env`, so it
  cannot touch a real database; `--database-url` points it at another database on purpose.
- `autoxide demo` also turns off outside services from the environment (SMTP, S3, OpenTelemetry, AI providers, provider
  modules), so a try-out never sends a real email or writes to a real bucket; `--keep-external-services` keeps them.
- `autoxide doctor` checks the tenant databases (`kernel.placements`): it names every one that is behind (its tenants
  get 503) or was left `migrating` by a process that stopped, and says how to fix it.
- The module repository generated by `cargo xtask new-module --external` now carries short rules for Cursor
  (`.cursor/rules/module.mdc`) and Copilot (`.github/copilot-instructions.md`) next to its `AGENTS.md`.
- New guide `docs/guides/rust-errors.md`: the seven Rust compiler errors people meet first when writing a module, with the
  real messages and the fix.
- Kernel: a database layer for modules, `autoxide_kernel::db`, so a module no longer depends on SeaORM. A table row is a
  `#[derive(Record)]` struct with typed columns (`Note::TITLE.eq(42)` does not compile), and `tenant.db()` filters every
  read, write, join and subquery by the tenant. An insert of another tenant's row is refused, and `ON CONFLICT DO UPDATE`
  never overwrites another tenant's row. The derive refuses, at compile time, a table that does not belong to the module.
  At startup the kernel checks each record a module declares (`Module::records`) against the live schema. The sample
  module `notes` uses it.
- Kernel: an HTTP layer for modules, `autoxide_kernel::http`, so a module no longer depends on axum, utoipa or
  validator. A handler takes `#[endpoint(…)]` (the grammar of `utoipa::path`) and must say who may call it:
  `permission = "…"`, `signed_in` or `public`, plus `approval = "agent"` for calls an AI agent must have
  approved. A missing declaration does not compile, and `x-permissions`, `x-public` and `x-approval` are generated, never
  written by hand. The standard 401 and 403
  responses, `operation_id` and the `ETag` header (`etag`) are filled in. `routes![…]` builds the module's routes for the
  new `Module::endpoints`. Types use `#[derive(Schema)]`, `#[derive(Params)]` and `#[derive(Validate)]`. The validation
  errors are the same as before. Handlers take `Path`, `Query` and `State` from the kernel, and answer with `NoContent` or
  `Download`. `autoxide_kernel::async_trait` replaces the `async-trait` crate. The sample module `notes` uses all of it,
  and its OpenAPI contract is unchanged.
- Module `mail`: bounce records and a suppression list for all mail, per tenant. A recipient address
  the receiving server refuses for good (SMTP 5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10; sender-side errors,
  full mailboxes and oversized mail are not counted) is recorded; after
  `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` hard bounces at least 24 hours apart it is suppressed for that
  tenant and new mail to it is skipped and counted. `GET /api/v1/mail/bounces` (`?email=`, `?suppressed=`), `/stats`,
  `POST /api/v1/mail/bounces/{id}/release`, `DELETE /api/v1/mail/bounces/{id}`; permissions
  `mail.bounces.read`, `mail.bounces.manage`; records kept `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`.
- Guide [Connecting MCP clients with OAuth sign-in](docs/guides/mcp-oauth.md) (English and Vietnamese): the settings,
  what the interface's consent page calls, connecting Claude, ChatGPT, Claude Code and other clients, revoking, common
  errors. CI signs in with the official MCP TypeScript SDK client against a real server on SQLite and PostgreSQL.
- OAuth 2.1 protected resource discovery for MCP and REST (MCP authorization 2026-07-28): RFC 9728 metadata at
  `/.well-known/oauth-protected-resource/mcp`, `/mcp/{module}` and `/api/v1`, RFC 8414 metadata at
  `/.well-known/oauth-authorization-server`, `resource_metadata` in every `WWW-Authenticate` challenge, audience
  checks for OAuth access tokens (RFC 8707) and `403 insufficient_scope` challenges for step-up (also in
  `_meta["mcp/www_authenticate"]` of an MCP tool error). The documents answer `404 oauth_unavailable` until a module
  provides the authorization server and `AUTOXIDE_HTTP_PUBLIC_URL` (without a path) is set.
- `Principal::credential()` and `Principal::is_session()` tell a sign-in session from an API key or an OAuth grant;
  actions reserved for a person's own session use them.
- OAuth 2.1 authorization server for MCP clients (MCP authorization 2026-07-28): Claude, ChatGPT and other MCP
  clients connect without pasting a key. Clients identify with a Client ID Metadata Document (or the deprecated
  dynamic registration at `POST /api/v1/auth/oauth/register`), the browser goes through
  `GET /api/v1/auth/oauth/authorize` (PKCE `S256` only, `iss` in every answer) to the interface's consent page
  (`AUTOXIDE_AUTH_OAUTH_CONSENT_URL`), which reads and decides the request with `/api/v1/auth/oauth/requests/{token}`.
  Opaque access tokens (`axo1_…`) carry only the permissions the person chose, never more than they currently have;
  refresh tokens rotate, and reusing a code or an old refresh token revokes the approval. People list and revoke
  their approvals at `/api/v1/auth/me/oauth-grants`; administrators with `auth.oauth_grants.manage` at
  `/api/v1/auth/oauth-grants`. Locking an account, signing out everywhere or changing the password with sign-out
  revokes its approvals; automation rules made through a client pause when its approval is revoked.
- Kernel: `ReferenceSource::referrers_page` (one page of the records of a module that point at a record, each with
  its key, `KeyedReferrer`) with a default implementation, so sources written before it keep compiling; the default
  reads at most `REFERRERS_PAGE_FALLBACK_LIMIT` referrers through `referrers` and cuts the page in memory — override
  it with a keyset page in your database. Build a `KeyedReferrer` with `KeyedReferrer::new(key, referrer)`: the
  struct is `#[non_exhaustive]`.
- Setting `AUTOXIDE_COMPLIANCE_PURPOSES_TENANT_MAX`: most processing purposes of its own a tenant may add (default
  200).
- Kernel: `autoxide_kernel::pagination::NaturalOrderPageQuery` (lists in a natural order: `order` defaults to
  `asc`), `SortChoicePageQuery` with `into_request` (lists with a `sort` choice: the default of
  `order` follows the chosen sort) and `page_of` (one page of a list that is not in the database).
- MCP list tools `address.list_provinces`, `address.list_communes`, `content.legal_templates`,
  `conversations.list_calls`, `notifications.list_my_devices`, `notifications.list_kinds` and `reporting.kinds`
  take `count` (`true`: also return `pagination.total` on the first page), like the `count` query parameter of REST.
- Kernel: `autoxide_kernel::mcp::PageInput::with_count` — a list tool built on `PageInput` passes its `count` input
  (`true`: also return `pagination.total` on the first page), like the `count` query parameter of REST.
- SMS templates per tenant: the text of every SMS that carries a one-time code can be set by the tenant to
  match the template it registered with the carriers for its SMS brandname — tenant settings
  `compliance.sms_template.phone_verification`, `compliance.sms_template.sign_in`,
  `orders.sms_template.order_lookup`, `orders.sms_template.address_change` and
  `bookings.sms_template.guest_code` (group `sms_template`, `PUT /api/v1/kernel/settings/{name}`). A template
  must contain `{code}` exactly once and only the placeholders of that message; unset, the previous text is
  sent. Kernel: `autoxide_kernel::sms::{check_sms_template, fill_sms_template, tenant_sms_text,
  SMS_TEMPLATE_GROUP}` for modules that send codes.
- Kernel: `autoxide_kernel::pagination::text_key_cursor` and `PageRequest::text_key_after` — cursor for a list
  ordered by an expression that is not one column (such as a `SUM` of a `GROUP BY`), so it pages with a keyset in
  the database. The `analytics` ranking lists use it.
- Releases carry a CycloneDX SBOM of the Rust crates (`autoxide.cdx.json`), the texts of the third-party licenses (`THIRD-PARTY-LICENSES.html`, also inside the image and every binary archive), and the binary embeds its dependency list (`cargo auditable`). Docs are published per release at a versioned documentation site (GitHub Pages).
- `autoxide rollback --to X.Y.Z` brings the main database and every tenant database back to the migrations of an
  earlier release (0.14.0 or later). `--dry-run` lists, per database, the migrations to revert and the tables and
  columns that would be dropped with how many rows they hold (on SQLite on a copy, on PostgreSQL inside a rolled-back
  transaction bounded by `--lock-timeout-seconds`); a real run needs `--yes`, and `--accept-data-loss` when data is
  dropped. Modules a binary adds itself are left as they are unless `--revert-untracked`. It is recorded as a
  migration run of kind `rollback`.
- `autoxide migrate manifest` prints every migration of the program, without a database.
- `GET /api/v1/kernel/placements/migrations` returns `kind`, `from_version` and `to_version` for each run.
- Module authors: `MigrationTrait::irreversible()` (default `false`) marks a migration a rollback must not cross.
- Rate limit per tenant, on top of the limits per client address and per API key:
  `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` / `_BURST` (off by default), or the plan's limit
  `kernel.api_rate_per_minute`; over it REST and MCP answer 429 `tenant_rate_limited` with
  `Retry-After`. Counted in memory or shared through the database like the API key limit. Only
  signed-in callers count, against the tenant they act in (their own, or one that delegated work to
  them): anonymous requests (whatever tenant they name), inbound webhooks, platform staff and support
  access never use a tenant's budget, and a sync batch counts once.
- AI daily token limit per plan: limit `ai.daily_tokens`; a plan that does not set it keeps
  `AUTOXIDE_AI_DAILY_TOKEN_LIMIT`. `GET /api/v1/ai/status` adds `daily_token_limited`, telling "no
  limit" apart from a limit of 0.
- Tenant settings `catalog.locales`, `menus.locales` and `menus.default_locale` (languages of product
  texts and website menus per tenant, like `content.locales`).
- Sign-in policy per tenant (organization settings at the tenant's root unit): `auth.staff_registration`
  (self-registration of staff, also for a first OIDC sign-in), `auth.password_min_length`,
  `auth.session_days` and `auth.totp_issuer`. A tenant can only make the server's policy stricter: a
  shorter password minimum or a longer session than the server's is ignored.
- Passkeys per tenant: tenant setting `auth.passkey_rp_id`, one of the tenant's verified domains, checked
  when set and at every use. Kernel: `TenantSetting::own_domain` and `SiteLinks::own_domain` for any
  setting whose value must be a domain the tenant has verified. `GET /api/v1/kernel/client-config` gives
  `auth.passkeys`, `auth.passkey_rp_id` and `auth.self_registration` for the request's tenant.
- CORS follows tenants' domains: in multi-tenant mode a page at `https://<domain>` of a tenant's
  verified domain may call the API from a browser without listing it in
  `AUTOXIDE_HTTP_CORS_ORIGINS` and without a restart, but only for that tenant (otherwise
  `403 tenant_origin_mismatch`; from such a page a refresh token, email link or export link of
  another tenant counts as wrong); the MCP endpoint's `Origin` check uses the same rule. A removed domain loses it at once
  on the server that removed it and within `AUTOXIDE_TENANCY_CACHE_SECONDS` on the others.
- Per-tenant links in mail: each mail link (password reset, email verification, invitation, sign-in
  link, email-change report, guest support ticket, complaint tracking, back-in-stock confirmation,
  advertising unsubscribe, comment verification and unsubscribe, newsletter confirmation and
  preferences) is a tenant setting of group `link` (`<module>.link.<page>`) holding the whole page
  address, path included. It is accepted only on a host the tenant controls (one of its verified
  domains, the address of its `kernel.public_url`, or the platform host of `AUTOXIDE_HTTP_PUBLIC_URL`
  on its default port), never on another tenant's verified domain, and checked again on every mail;
  otherwise the server's address is used as before. Support, compliance, inventory and notifications mails now follow `kernel.public_url`
  too.
- Tenant settings `newsletter.postal_address` (defaults to the owner's name and address in the tenant's
  legal profile, then `AUTOXIDE_NEWSLETTER_POSTAL_ADDRESS`), `content.embed_hosts` and
  `analytics.allowed_hosts`.
- Threat model of the core in `docs/THREAT_MODEL.md` (Vietnamese: `docs/THREAT_MODEL.vi.md`): STRIDE per trust
  boundary (HTTP, MCP, kernel, modules, database, placement, external providers, AI), the existing control for each
  threat with a pointer to the code or decision, open items, and suggested focus areas for outside penetration testers.
- `autoxide config` and the start-up log of `autoxide serve` name an `AUTOXIDE_…` variable that is not a setting (a
  misspelling such as `AUTOXIDE_PORT` used to be ignored in silence) and suggest the closest real name.
- `docs/DEPLOY.md`: "B+", one binary with PostgreSQL from scratch, and "3b", trying the binary by hand (`migrate up`
  before `serve`, `AUTOXIDE_HTTP_ADDRESS`, a first request with data); the README points to them for people without Docker.
- Module `ledger`: `POST /api/v1/ledger/payments/{id}/simulate` (MCP tool `ledger.simulate_payment`)
  completes a simulated payment inside a sandbox, through the same path as a partner notification
  (`succeeded`, `failed`, or `needs_review` for another amount). Off unless the operator sets
  `AUTOXIDE_LEDGER_SANDBOX_SIMULATION=true`; only for `pending` payments created inside the sandbox.
- Testkit: `McpClient::with_header` sends an extra header (e.g. `Autoxide-Tenant`) with every MCP request.
- Docs: "Try it without real accounts" in the shop guide (several tenants, `autoxide tenant create`, a sandbox,
  `Autoxide-Tenant` on every call, completing the simulated payment); the shop guide also covers the tax profile,
  an invoice series without an e-invoice provider, your own delivery fees, payment method values and how a guest
  gets an `Order-Token`; the promotions guide has a complete coupon sequence (notice province setting, code,
  notice record, activation) and explains `promotions.reason.no_reference_price`. The sandbox guide no longer
  says payments succeed by themselves and no longer uses `uuidgen`.
- Module `ledger`: `NewPayment::expires_by` / `NewTransferPayment::expires_by` cap a payment's deadline (the
  link at the partner expires at the same moment); `orders` uses it so a new attempt never outlives the
  order's deadline.
- Module `orders`: payment actions (checkout, `payment-link`) carry `ledger_payment_id`, the id to use
  with `GET /api/v1/ledger/payments/{id}`; `payment_id` stays the order's own payment.
- Module `ledger`: a refund the partner refuses opens a `refund_failed` item in the reconciliation queue
  (unless the payment's `late_payment` item is still open); it closes on its own once the payment is
  refunded in full. `autoxide_ledger::api::refund_refused` tells a final refusal from an error worth
  sending again (409, 429, 5xx).

### Changed

- Compatibility policy (`docs/COMPATIBILITY.md`): before 1.0 a minor release may break the HTTP API too,
  like every other contract; each break is listed under **Changed** or **Removed** with what to do
  instead. From 1.0.0 the policy applies in full and nothing in `/api/v1` breaks. The earlier wording
  said both that a `0.x` minor may break any contract and that the HTTP API already could not.
- Pending approval requests (`x-approval`) can only be decided from a person's sign-in session: an API key of
  kind `human` or an OAuth client no longer approves or rejects them, and sees only its own requests.
- Automation runs now follow their rule: editing a rule (even only renaming it) or enabling it again stops its runs
  still in progress or waiting, with `automations.rule_changed`, and deleting a rule ends its waiting runs with
  `automations.rule_not_active`. Before, a run kept the rule as it was when it started and finished it. Start the rule
  again if a stopped run was still needed.
- `autoxide backup` no longer needs the database migrated first: a backup keeps the schema of its source exactly as
  it is (`backup.json` lists the migrations it holds), so you can back up right before an upgrade and the release you
  upgrade from can restore it. Scheduled backups do the same. It refuses a database with no Autoxide tables (often a
  wrong `DATABASE_URL`) instead of writing an empty backup.
- `autoxide restore` checks the whole backup before it touches the target, and refuses with a clear message a backup
  made by a newer release or holding data of modules that are turned off or missing; the target stays empty, so you
  can fix the setting and run it again.
- `autoxide backup --all` also backs up every placement, with its own file storage, into `placements/<name>/`;
  `backup.json` of the main database is written last, so an interrupted run never looks complete.
  `autoxide restore <dir> --placement <name>` restores one into that same placement, once its database is empty
  again; the placement is marked `migrating` meanwhile.
- **Breaking:** public content search (`GET /api/v1/content/public/posts?q=`, the word part of
  `GET /api/v1/content/public/search`, content suggestions) matches whole words, ignoring case and accents
  (`ca phe` finds "Cà phê"), and word prefixes from 3 letters (`lat` finds "Đà Lạt"). It no longer matches any
  substring (`alat` finds nothing). It returns the 1,000 newest matching entries, after the other filters (website,
  category, author); a search that takes longer than 2 seconds answers `503` rather than a partial list. Text
  written without spaces (Chinese, Japanese, Thai…) is one long "word": a run longer than 64 characters is not
  indexed, and a run is found by its beginning.
- `GET /api/v1/content/public/posts?q=` now shares the public search limits
  (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY`, `AUTOXIDE_CONTENT_PUBLIC_SEARCH_PER_ADDRESS_PER_MINUTE`) and
  answers `429` past them. `AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY` now counts searches and content suggestions
  together on each database and is lowered automatically to the read pool minus 2, so public search never takes
  every read connection; a quarter is kept for suggestions, which leave out posts and pages when it is full.
- The Docker image is now distroless (Debian 13 `cc` base): no shell, `cat`, `rm`, `curl` or package manager, smaller to patch. It still runs as user `10001`, so existing volumes keep working. **Action needed:** anything that used `docker exec … sh`, `cat` or `curl` inside the container must use `docker debug` / `kubectl debug` or an `autoxide` command instead. The quickstart commands `exec autoxide cat data/initial-admin-password` and `exec autoxide rm data/initial-admin-password` are replaced by `exec autoxide autoxide initial-password` and `exec autoxide autoxide initial-password --remove`.
- New command `autoxide initial-password [--remove]`: prints (or deletes) the file where `autoxide serve` wrote the generated password of the first administrator (`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT`). Exit 1 when the file does not exist, 2 for invalid configuration. It also works outside Docker.
- New command `autoxide healthcheck` (exit 0 when `/health/ready`, or `/health/live` with `--live`, answers 200): the image's `HEALTHCHECK` and the `app` service of `compose.yml` use it, so `docker compose ps` shows `healthy`. It reads only `AUTOXIDE_HTTP_ADDRESS`, so it needs no other setting; a server that never started (for example for a missing setting) simply does not answer and the container reports `unhealthy`.
- Cancelling an invoice whose e-invoice provider cannot cancel a sent invoice (SePay eInvoice, e.g. when the seller has
  no tax profile) now returns `409 invoices.einvoice_cancel_unsupported` (parameter `provider`) instead of
  `422 einvoice.not_supported`; issue an adjustment or a replacement instead (D-20261127-einvoice-cancel-unsupported).
- Contributors: `./gate.sh` (including `GATE_LOCAL=off ./gate.sh --quick`) type-checks the TypeScript SDK and the guide
  examples with `tsc --noEmit` when Node.js is installed and the SDK, the contract or `docs/guides` changed; it clears
  the old extracted examples first, reinstalls `node_modules` when `package-lock.json` changed, and runs when the
  branch point cannot be found (shallow clone) (D-20261127-gate-tsc).
- An idle server runs far fewer SQL statements in the background: each second the event dispatcher and the job
  worker ask in one statement per database which modules have work, instead of querying every module's table.
  Delivery of events and jobs is as fast as before.
- For authors of external modules: `KeyedReferrer` (returned by `ReferenceSource::referrers_page`) is now
  `#[non_exhaustive]`. Build it with `KeyedReferrer::new(key, referrer)` instead of a struct literal, so fields can be
  added later without breaking your module.
- The compliance, AI, tax and money guides now say what core does not do yet after the first legal review, and
  what the deployer covers meanwhile: listing goods is not blocked by seller identity verification yet; no
  handling of children's personal data; AI, mail, SMS and storage providers abroad are not added to the
  processing register by themselves; marketplace withholding is computed and booked but not withheld on each
  payout, certified or declared. The module guide cites Decree 356/2025/ND-CP instead of Decree 13/2023/ND-CP.
- Legal rules updated after the first legal review (all need checking against the original texts): the Ministry
  of Industry and Trade checklists `moit.checklist.*` and the case deadlines `cases.deadlines` have version 2 from
  1 July 2026 citing the E-commerce Law 122/2025/QH15 and Decree 248/2026/ND-CP (replacing Decrees 52/2013 and
  85/2021), with the transition notes; `privacy.subject_requests` version 2 cites Decree 356/2025/ND-CP (72 hours
  kept, stricter) and lists the days to carry a request out; the promotions pack `vn` version 2 cites Decree
  239/2026/ND-CP from 26 June 2026 and keeps the 50% discount cap and 120 discount days a year as cautious
  defaults; data residency docs cite the Cybersecurity Law 116/2025/QH15.
- On a marketplace (`kernel.business_model = marketplace`) with module `compliance`, a product of a seller (any branch
  other than the tenant's root) can only go `active` once the seller's identity is verified; otherwise
  `POST /api/v1/catalog/products/{id}/status` and the MCP tool `catalog.set_product_status` answer
  `compliance.kyc_required` (403). The seller is the owning branch or a branch above it (below the root); one
  verified branch in that chain is enough. With module `compliance` turned off, goods of a seller on a marketplace
  cannot go on sale (`catalog.seller_verification_unavailable`, 403). Whether verification is required follows the dated rule `kyc.required_activities`
  (E-commerce Law 122/2025/QH15, Decree 248/2026/ND-CP Article 18). Goods already on sale are not re-checked.
- The start-up log line "migrations applied" no longer lists every migration name (hundreds on a first start); it
  shows the count, and the names are at `debug` level.
- Issuing an invoice document when the unit has no active series for the document's kind and year of issue now
  returns `409 invoices.no_active_series` (parameter `year`) instead of `404 invoices.series_not_found`; create a series
  with `POST /api/v1/invoices/series`. `invoices.series_not_found` now only means the series pinned on the document
  does not exist (D-20261127-no-active-series-code).
- New 403 answers where `auth.roles.manage` alone used to be enough: `PUT /api/v1/auth/users/{id}/roles` and
  `PUT /api/v1/auth/users/{id}/memberships` when a role given or taken away is beyond the caller, `DELETE
  /api/v1/auth/roles/{id}` when the role is beyond the caller (`auth.role_beyond_you`), and `PUT
  /api/v1/auth/roles/{id}` when the change adds, widens or unbans a permission the caller lacks
  (`auth.permission_beyond_you`) or turns off `requires_mfa` of a role the caller could not give
  (`auth.role_beyond_you`). Allowed before 1.0 by the compatibility policy (D-20261125-api-break-before-1-0).
- `autoxide migrate up` and `down` print one line per module when there are many migrations (a first start has about
  four hundred); `autoxide migrate status` lists each one. `migrate down --steps 0` is refused.
- `backup` and `restore` no longer log a line per table (they print the summary); the per-table lines are at `debug`.
- While the server drains (graceful shutdown), the `/health/ready` answers `shutting_down` are logged at `debug`, not
  `ERROR`; request log lines carry `tenant_id` once.
- A database that cannot be reached (wrong port, server down) is reported with its root cause next to the pool
  timeout; an error in `.env` names the variable (and never echoes the line, which may hold a password).
- The "SMTP is not set" warning is logged when mail is first written to a file, not at the start of every command.
- The error text of `copy`, `backup` and `restore` names the right command (`autoxide backup`, `autoxide restore`).
- `AUTOXIDE_AUTH_TOKEN_SECRET` is described as recommended, not required, in `docs/DEPLOY.md`.
- Turned-off modules (`AUTOXIDE_MODULES`) keep their duties toward personal data ("dormant mode"): a
  person's data export includes their part and deleting an account deletes the person's data in them;
  deleting a tenant for good deletes their rows, a tenant data export includes them, and moving,
  splitting or merging a tenant takes their tables along (their own migrations are applied first, only
  where they already have tables). Moving / splitting / merging no longer answers
  `409 tenant_move_modules_off`. Modules: new `Module::dormant` hook (default: nothing) with
  `DormantContext::{personal_data, on_user_deleted}`; see `docs/MODULES.md`.
- Operators: `autoxide migrate up` (and migrate on start) also applies the new migrations of a turned-off
  module to a database that already has its tables, never creating them elsewhere. After an upgrade where
  a turned-off module brings a new migration, `autoxide serve` refuses to start until `migrate up` runs, as
  for any module. `autoxide migrate down <module> --steps 1000` now works on a turned-off module: once all
  its migrations are reverted it counts as not installed (nothing pending, `migrate up` does not recreate
  its tables).
- **Breaking (pre-1.0, D-20261125-list-pages):** these `GET` endpoints keep their path but now return one page,
  `{"data": […], "pagination": {"limit", "next_cursor"}}`, instead of the whole list in `data`. They take `limit`
  (1–200, default 50), `cursor` (the `next_cursor` of the previous page), `order` (`asc` / `desc`) and `count=true`
  (adds `pagination.total` on the first page). To adapt, read the items from `data` as before and, while
  `pagination.next_cursor` is not `null`, request again with `cursor=<next_cursor>` and the same filters.
  - In a natural order (`order` defaults to `asc`): `/api/v1/address/provinces` and
    `/address/provinces/{code}/communes` (by code), `/automations/templates` (by id), `/bookings/exceptions` (by
    start time), `/bookings/public/services` (by name), `/content/menus` and `/content/placements` (by key),
    `/content/templates` (by key; before: file order), `/inventory/reports/valuation` (by warehouse id, then
    currency), `/invoices/export-profiles` (by name), `/notifications/kinds` and `/notifications/me/preferences`
    (by kind), `/reporting/kinds` (by name), `/reporting/lag` (by tenant id), `/webhooks/events` (by name).
  - Newest first (`order` defaults to `desc`): `/api/v1/audit/activity`, `/content/entries/{id}/schedules`,
    `/content/public/feed`, `/conversations/threads/{id}/calls`, `/customers/me/gift-cards`,
    `/customers/me/recently-viewed`, `/customers/reminder-rules`, `/customers/referral-rules`,
    `/notifications/me/device-tokens`, `/notifications/templates/{kind}/{channel}/{locale}/versions`.
  - `/api/v1/audit/activity` and `/content/public/feed` already took `limit`: it now follows the shared rule
    (1–200, default 50; before 1–100, default 20).
  - MCP tools changed the same way (same parameters, result `{"data", "pagination"}`): `address.list_provinces`,
    `address.list_communes`, `content.legal_templates`, `conversations.list_calls`, `notifications.list_kinds`,
    `notifications.list_my_devices`, `reporting.kinds`. Follow `pagination.next_cursor` with the same arguments.
- **Breaking (pre-1.0, D-20261125-list-pages):** these `GET` endpoints keep their path but now return one page,
  `{"data": […], "pagination": {"limit", "next_cursor"}}`, instead of the whole list in `data`. They take `limit`
  (1–200, default 50), `cursor` (the `next_cursor` of the previous page), `order` (`asc` / `desc`) and `count=true`
  (adds `pagination.total` on the first page). To adapt, read the items from `data` as before and, while
  `pagination.next_cursor` is not `null`, request again with `cursor=<next_cursor>` and the same filters.
  - In a natural order (`order` defaults to `asc`): `/api/v1/plans/catalog` (by code), `/plans/store/products` (by
    the store's product id; before: by store, then product id), `/plans/usage` and
    `/plans/tenants/{tenant_id}/usage` (by limit key; before: catalog order), `/tax/jurisdictions` (by code),
    `/tax/categories`, `/tax/rates`, `/tax/withholding-rates`, `/tax/rules` (the same order as before),
    `/organizations/public/stores` (by the position the tenant set, then unit id; before: then display name),
    `/organizations/settings` and `/organizations/units/{id}/settings` (by key), `/organizations/unit-types` (by
    code), `/organizations/units/{id}/ancestors` (nearest first, as before), `/analytics/event-types` and
    `/analytics/funnels` (by key), `/me/flags` (by key), `/me/permissions` (by name), `/me/pins` (display order),
    `/notifications/templates` (by kind, then the order the texts were first saved; before: by kind, channel,
    language).
  - Rankings, most first (`order=asc`, the default; `desc` puts the fewest first): `/api/v1/analytics/pages`,
    `/analytics/sources`, `/analytics/campaigns`, `/analytics/types`, `/analytics/objects`. Their `limit` now
    follows the shared rule (1–200, default 50; before 1–100, default 10), and every ranked value can be reached by
    following `next_cursor` (before: only the top `limit`).
  - Newest first (`order` defaults to `desc`): `/api/v1/plans/billing-periods` and
    `/plans/tenants/{tenant_id}/billing-periods` (before: at most 200 rows), `/plans/tenants/{tenant_id}/overrides`
    (before: oldest first), `/plans/store/purchases` (most recently changed first, as before), `/tax/packs` (most
    recently imported first; before: by code, newest version first), `/customers/me/wishlist` (most recently added
    first, as before), `/me/views` (before: at most 500 rows).
  - MCP tools changed the same way (same paging parameters as the endpoint, result `{"data", "pagination"}`):
    `plans.list_usage`, `tax.rates`, `organizations.get_settings`, `analytics.top_pages`,
    `analytics.top_objects` (their `limit` is now 1–200, default 50). Follow `pagination.next_cursor` with the same
    arguments.
- Every paged MCP list tool of these modules now also takes `count` (`true` adds `pagination.total` on the first
  page), like REST: `customers.list_groups`, `customers.search_customers`, `notifications.list_messages`,
  `notifications.list_my_inbox`, `organizations.list_groups`, `organizations.list_units`, `plans.list_plans`,
  `plans.list_signups`, `kernel.list_sandboxes`, `kernel.list_sandbox_messages`, `kernel.request_log`.
- Wishlist items and notification template texts get an internal `id` (UUIDv7) column used by the cursor; existing
  rows get one when the migration runs. The API responses do not show it.
- `GET /api/v1/kernel/whats-new` without `since`: before, the five newest versions; now every version, one page at a
  time — send `limit=5` for the old answer.
- `GET /api/v1/auth/me/identities`, `/auth/oidc-providers`, `/auth/oidc/providers`, `/auth/scim/group-mappings`:
  before, oldest first; now newest first (`order=asc` for the old order).
- `GET /api/v1/auth/roles/counts`: before, by role id (oldest first); now in the order of `/auth/roles`.
- `GET /api/v1/kernel/records/{kind}/{id}/activity`: before, ordered by `at`; now by when each line was recorded.
- `GET /api/v1/kernel/custom-fields`: fields with the same `position` were ordered by key; now by id.
- `limit` of `GET /api/v1/kernel/jobs`, `/kernel/records/{kind}/{id}/activity` and `/kernel/devtools/events`: before,
  each endpoint's own parameter; now the shared paging parameter (1–200, default 50), with `cursor` for the next page.
- `GET /api/v1/auth/support-grants`, `/kernel/approvals`, `/kernel/placements/migrations`, `/kernel/tenants/{id}/exports`
  and `/kernel/records/{kind}/{id}/notes`: before, silently cut at 50 or 200 rows; now every row, page by page.
- `GET /api/v1/kernel/approvals` and `/kernel/custom-fields` (and the MCP tools `kernel.list_approvals`,
  `kernel.list_custom_fields`) read a bounded number of rows per request: a page may hold fewer than `limit` items,
  even none, while `pagination.next_cursor` is set — keep following the cursor until it is `null`. With `count=true`,
  `pagination.total` is left out when the list is too long to count in one request.
- `PUT /api/v1/kernel/reasons/{list}/{code}`: a tenant adds at most `AUTOXIDE_REASONS_TENANT_MAX` reasons of its own to
  one list (default 200); one more is refused with `409 kernel.reason_limit_reached`.
- Upgrading runs migration `auth` m0047: a membership row without a unit (`org_id` empty, from old or hand-edited data)
  is attached to the root unit, where it already granted its role; duplicates of an existing root membership are
  removed.
- `GET /api/v1/kernel/custom-fields` (and `kernel.list_custom_fields`) filters the record types you may read in the
  database, so a page cursor never points at a field of a record type you cannot read. The default
  `RecordHistory::history_page` leaves `pagination.total` out when it reads its full fallback of 10 000 events.
- **Breaking (pre-1.0, D-20261125-list-pages):** these `GET` endpoints of `auth` and the kernel keep their path but
  now return one page, `{"data": […], "pagination": {"limit", "next_cursor"}}`, instead of the whole list in `data`.
  They take `limit` (1–200, default 50), `cursor` (the `next_cursor` of the previous page), `order` (`asc` / `desc`)
  and `count=true` (adds `pagination.total` on the first page). To adapt, read the items from `data` as before and,
  while `pagination.next_cursor` is not `null`, request again with `cursor=<next_cursor>` and the same filters.
  - In a natural order (`order` defaults to `asc`): `/api/v1/auth/permissions` (by name), `/auth/users/{id}/roles`
    (by name), `/auth/users/{id}/memberships` and `/auth/me/memberships` (by unit id), `/auth/memberships/counts`
    (the root unit first, then by unit id), `/auth/me/tenants` (your own tenant, then delegations, then support
    grants; within each by tenant id), `/auth/delegations/tenants` (level by level, each level by slug),
    `/kernel/blocks` (by name), `/kernel/connections/webhooks` (by path), `/kernel/custom-fields` (by `position`,
    then id; before: then key), `/kernel/modules` (start order), `/kernel/placements` (by name),
    `/kernel/reasons/{list}` (by position, then code), `/kernel/records/types` (by name), `/kernel/sandboxes/promotable`
    (by kind), `/kernel/settings` and `/kernel/tenants/{id}/settings` (by name), `/kernel/sync/resources` (by name),
    `/kernel/tags` (by name ignoring case and accents), `/kernel/texts` (by key), `/kernel/whats-new` (newest version
    first). `/kernel/whats-new` without `since` now lists every version (before: the five newest): send `limit=5` for
    the old answer.
  - Newest first (`order` defaults to `desc`): `/api/v1/auth/delegations` (both directions), `/auth/me/identities`
    (before: oldest first), `/auth/oidc-providers` (before: oldest first), `/auth/oidc/providers` (before: oldest
    first), `/auth/roles/counts` (in the order of `/auth/roles`; before: by role id, oldest first),
    `/auth/scim/group-mappings` (before: oldest first), `/auth/scim/tokens`, `/auth/support-access`,
    `/auth/support-grants` (before: at most 200 rows without `tenant_id`), `/kernel/approvals` (before: at most 200),
    `/kernel/jobs`, `/kernel/placements/migrations` (before: at most 50), `/kernel/tenants/{id}/exports` (before: at
    most 50), `/kernel/records/{kind}/{id}/notes` (before: at most 200), `/kernel/records/{kind}/{id}/activity` (by
    when each line was recorded; before: by `at`), `/kernel/devtools/events`.
  - `limit` of `/kernel/jobs`, `/kernel/records/{kind}/{id}/activity` and `/kernel/devtools/events` is now the shared
    paging parameter (same range 1–200, default 50); an invalid value is reported with the other problems of the
    request in one `422`.
  - MCP tools changed the same way (same paging parameters as the endpoint, result `{"data", "pagination"}`):
    `auth.get_user_roles`, `auth.list_permissions`, `auth.count_memberships`, `auth.count_role_members`,
    `auth.list_oidc_providers`, `auth.list_my_identities`, `kernel.list_approvals`, `kernel.list_connection_webhooks`,
    `kernel.list_custom_fields`, `kernel.list_modules`, `kernel.list_promotable`, `kernel.list_settings`. Follow
    `pagination.next_cursor` with the same arguments.
- `auth.list_users`, `auth.list_invitations` and `auth.list_memberships` (MCP) now also take `count` (`true` adds
  `pagination.total` on the first page), like REST.
- **Breaking (pre-1.0, D-20261125-list-pages):** these `GET` endpoints of `catalog`, `compliance`, `orders` and
  `promotions` keep their path but now return one page, `{"data": […], "pagination": {"limit", "next_cursor"}}`,
  instead of the whole list in `data`. They take `limit` (1–200, default 50), `cursor` (the `next_cursor` of the
  previous page), `order` (`asc` / `desc`) and `count=true` (adds `pagination.total` on the first page). To adapt,
  read the items from `data` as before and, while `pagination.next_cursor` is not `null`, request again with
  `cursor=<next_cursor>` and the same filters.
  - In a natural order (`order` defaults to `asc`): `/api/v1/catalog/attributes` (by code), `/catalog/categories`
    and `/catalog/public/categories` (by depth, position, then id: parents before children),
    `/catalog/categories/{id}/attributes`, `/catalog/products/{id}/attributes` and
    `/catalog/variants/{id}/attributes` (in the order of the last `PUT`; before: by effective date for categories),
    `/catalog/restriction-rules` (by jurisdiction, code, effective date), `/catalog/products/counts` (one row per
    key, in the fixed order of the keys), `/compliance/documents` (by kind, then id),
    `/compliance/documents/{id}/acceptance-stats` (by version), `/compliance/me/pending-acceptances` (by kind),
    `/compliance/me/consents` (by purpose, then id), `/compliance/rules` (by jurisdiction, key, newest effective
    version first), `/compliance/policies`, `/compliance/purposes`, `/compliance/public/purposes` and
    `/compliance/tracking-providers` (by key), `/compliance/retention` (by module, then name),
    `/orders/risk/cod-blocks` (expiring soonest first), `/orders/reports/sales` (by shop, channel or product: biggest
    `gross` first, then by `key`; by day or month: oldest first), `/promotions/legal-limits` (by promotion kind,
    program kind, jurisdiction), `/promotions/notice-rules` (by promotion kind, jurisdiction),
    `/promotions/promotions/{id}/stats` (oldest day first), `/promotions/promotions/{id}/versions` (by version),
    `/promotions/public/promotions/for-product/{product_id}` (cheapest first).
  - Short ranked lists, best first (`order=asc`, the default): `/api/v1/catalog/public/products/{id}/similar` (at
    most 12), `/catalog/public/products/{id}/frequently-bought-together` (at most 20) and
    `/catalog/public/search/suggest` (at most 10). Their `limit` now follows the shared rule (1–200, default 50;
    before 1–12 default 8, and 1–10 default 10): send `limit=8` to keep a product page as it was.
  - Newest first (`order` defaults to `desc`): `/api/v1/catalog/orders/{id}/downloads`,
    `/catalog/products/{id}/documents`, `/catalog/rounding-rules`, `/catalog/variants/{id}/digital-assets`,
    `/orders/me/orders/{id}/documents`, `/orders/public/orders/{id}/documents`, `/orders/me/warranties`,
    `/orders/warranties`, `/orders/risk/cod-rules`, `/orders/{id}/refunds`,
    `/promotions/promotions/{id}/conflicts`, `/promotions/promotions/{id}/participations` (before: oldest first
    for the documents, digital assets, downloads, product documents, rounding rules, refunds and participations).
  - MCP tools changed the same way (same paging parameters as the endpoint, result `{"data", "pagination"}`):
    `catalog.list_categories`, `compliance.documents`, `compliance.pending_acceptances`, `compliance.purposes`,
    `compliance.retention`, `orders.lookup_warranty`. Follow `pagination.next_cursor` with the same arguments.
- Every paged MCP list tool of these modules now also takes `count` (`true` adds `pagination.total` on the first
  page), like REST: `catalog.list_products`, `catalog.list_collections`, `compliance.incidents`,
  `compliance.kyc_profiles`, `compliance.legal_profiles`, `compliance.list_cases`, `compliance.subject_requests`,
  `compliance.tracking_tags`, `compliance.websites`, `orders.list_orders`, `orders.list_returns`,
  `promotions.list_promotions`.
- A list whose filter and paging parameters are both wrong (`/promotions/promotions/{id}/stats`,
  `/promotions/promotions/calendar`, `/orders/reports/sales`, `/catalog/public/search/suggest`) answers one `422`
  naming every field.
- **Breaking (pre-1.0, D-20261125-list-pages):** `GET /api/v1/kernel/records/{kind}/{id}/usages` now returns one
  page, `{"data": […], "pagination": {"limit", "next_cursor"}}`, instead of at most `limit` records in `data`. It
  takes the shared `limit` (1–200, default 50), `cursor`, `order` and `count`; follow `pagination.next_cursor` to read
  every record that points at the one asked about, across every module. Order: when the pointing row was created,
  newest first (before: posts by last update, then menu items in no set order).
- `POST /api/v1/compliance/purposes` answers `409` with code `compliance.purpose_limit_reached` once the tenant has
  `AUTOXIDE_COMPLIANCE_PURPOSES_TENANT_MAX` purposes of its own (default 200); changing an existing purpose, or
  overriding a default one, is not limited.
- `GET /api/v1/kernel/custom-fields` without `target`: the subtypes of a record type are matched case-sensitively on
  both databases (on SQLite, a field of `Shop.kind.x` was read, then dropped, for a reader of `shop.kind`, using up
  the rows read per request).
- `GET /api/v1/compliance/documents/{id}/acceptances`, `GET /api/v1/orders/returns` and `GET /api/v1/orders/reviews`
  check the permission before the paging parameters: a caller without it gets `403`, not `422`.
- The 31 remaining MCP list tools (`address.search_units`, `audit.list_entries`, `bookings.list_bookings`,
  `comments.queue`, `comments.unanswered`, `content.list`, `content.list_banners`, `content.list_revisions`,
  `content.list_theme_variants`, `content.list_types`, `conversations.list_callbacks`, `conversations.list_threads`,
  `forms.list`, `forms.list_submissions`, `inventory.get_levels`, `inventory.list_low_stock`,
  `inventory.list_movements`, `invoices.documents`, `ledger.entries`, `ledger.exceptions`, `ledger.holds`,
  `ledger.payouts`, `media.list`, `media.list_tags`, `newsletter.find_subscribers`, `newsletter.list_lists`,
  `reporting.facts`, `shipping.list_cod_discrepancies`, `shipping.list_shipments`, `support.list_tickets`,
  `webhooks.list_deliveries`) take `count` (`true`: also return `pagination.total` on the first page), like REST.
- Guide for API clients: [Upgrading clients: every list is a page](docs/guides/list-pages-upgrade.md)
  ([Vietnamese](docs/guides/list-pages-upgrade.vi.md)).
- **Breaking (pre-1.0, D-20261125-list-pages-kernel):** lists with a `sort` parameter now default `order` by the chosen
  sort — newest first for a time, A→Z / smallest first for a name or size. `GET /api/v1/media?sort=name|size`,
  `GET /api/v1/media/folders?sort=name` and `GET /api/v1/media/tags` (sorted by name by default) used to default to
  Z→A; send `order=desc` to keep the old order. MCP `media.list` follows the same rule.
- OpenAPI: `limit`, `cursor`, `order` and `count` of every list carry their description on the parameter again (shown
  by API explorers); `order` stays a plain `"asc" | "desc"` enum with its default.
- **Breaking:** list endpoints return `Page<T>` (`{"data": [...], "pagination": {"limit", "next_cursor",
  "total"?}}`) with `limit` / `cursor` / `order` / `count`, instead of every item at once. Follow
  `pagination.next_cursor` until it is `null` to get the whole list. This release: `GET
  /api/v1/support/routing-rules` (order: as tried, `position` then creation; `order=desc` reverses),
  `GET /api/v1/support/tickets/{id}/reply-drafts` (newest first), `GET /api/v1/support/macros` (by name;
  no longer capped at 500).
- Code that builds its own `Principal` (a background job, a module in another repository) must set
  the tenant it acts in with `Principal::in_tenant`: unit permission checks now look the unit up in
  that tenant's organization tree, so a tenant-wide principal left on the default tenant is refused
  (`org_out_of_scope`) in any other tenant.
- `autoxide-testkit`: new `TestAppBuilder::without_permission_gate()` builds a test app without the kernel layer
  that enforces `x-permissions`, so a test can compare what the services accept with the documented permission
  lists. It relies on the kernel feature `permission-audit`, which only the testkit turns on; a running application
  never has this switch.
- A `permission_denied` error from an endpoint that accepts several permissions now names every one of them and
  says that one is enough. Services can check "any of these permissions" with the new `Principal::require_any`,
  which asks for a recent sign-in (step-up) only when every listed permission the caller holds is high-risk; the
  order of the list does not matter. Services still call `Principal::require` for a high-risk permission where they
  use it.
- The permission layer follows an operation's own `HEAD` declaration (a public `HEAD` stays public); a route
  without one guards `HEAD` like its `GET`. It finds the operation of a request with a map lookup instead of a scan.
- Pausing, disabling or deleting an automation rule with a very large number of waiting runs no longer fails.
- The kernel enforces each operation's `x-permissions` before the handler runs: an authenticated caller who has none
  of the listed permissions is refused with 403 `permission_denied`. Modules, including modules built outside this
  repository, must list in `x-permissions` every permission their service accepts for the operation (one of them is
  enough); an operation open to any signed-in user keeps `x-permissions: []`.
- New OpenAPI extension `x-buyers: true`: a buyer account (which has no permissions) may call the operation even
  though it lists `x-permissions`; staff still need one of them. Used by the buyer endpoints of `promotions`.
- The kernel's `x-permissions` enforcement is a change to the module contract and also applies to modules built
  outside this repository: check that every operation of such a module lists each permission its service accepts.
  `HEAD` requests are checked like `GET`, and a caller that cannot be authenticated gets 401 before the request
  body or headers are checked. The per-tenant request limit now runs before the permission check, so refused
  requests count against the tenant's budget.
- The server refuses to start when a module declares two retention policies with the same name
  (`Module::retention`), instead of failing `GET /api/v1/compliance/retention` with `500`.
- Module `auth`: `POST /api/v1/auth/scim/group-mappings` gives the role to every current member of the group even
  when some of them fail (for example the plan's staff limit is reached), and answers `201` with `granted_user_ids`
  (members who hold the role now) and `failed` (`user_id`, `code`, `message`) instead of an error after the rule was
  already saved. The plan's staff count now follows who actually holds a role after a SCIM sync.
- Module `auth`: a SCIM token can no longer change any attribute (`userName`, `externalId`, the name) of an account
  with permissions its creator lacks — before, only the email and `active` were checked. `userName` and
  `externalId` are what the identity provider matches people by.
- Module `auth` (security): when SCIM changes the email of a linked account, the account is signed out everywhere and
  its password, passkeys, two-step sign-in, API keys, pending sign-in links and external sign-in links are removed in
  the same step. Someone who held the account under the old email can no longer keep it after the identity provider
  hands it to the real person. After a group write, members still missing a role the group's rules give are synced
  again (at most 100 each time); reads that decide roles right after a write no longer use a read replica. SCIM
  tokens the account created are revoked too, and a SCIM token stops giving or taking away anything once its creator
  no longer holds `auth.scim.manage`.
- **Action needed:** a SCIM email change revokes that account's API keys. Machine-to-machine integrations that use an
  API key of a person's account stop working when the identity provider changes that person's email (for example
  when the company moves to a new email domain). Run integrations under a separate service account whose email the
  identity provider does not manage.
- The TypeScript SDK is now type-checked with TypeScript 7 in development and also with TypeScript 5.0.4, the
  lowest supported version; projects importing the SDK source can use TypeScript 5.0 or newer.
- Kernel: `Delivered::org_id()` reads the organization unit an event is about (`org_id`, `after.org_id` or
  `before.org_id` of the payload); modules record events about a unit's data with its `org_id`.
- **Behaviour change**, module `automations`: a rule attached to a unit below the tenant's root no longer starts
  for events that do not carry an `org_id` (top level, `after` or `before`); rules at the root are unchanged.
  Events that carry no `org_id` yet, although their data belongs to a unit, so a branch rule on them stops
  starting until their module adds it: `notes`, `menus`, `forms` and `organizations` (every event); `promotions` (every event: `org_id` sits under
  `after.promotion`); `content` (`entry_*`, `review_*`, `type_changed`); `media` (`item_*`); `bookings`
  (`booking_*`, `schedule_replaced`, `exception_*`); `conversations` (`message_*`, `typing`, `recording_*`);
  `support` (`message_added`, `message_hidden`, `ticket_linked`, `satisfaction_recorded`, `auto_repl*`,
  `tickets_claimed`); `catalog` (`variant_*`, `preorder_date_changed`, `price_effective`, `downloads_*`);
  `customers` (`profile_updated`, `profile_linked`, `contact_revealed`, `group_*`); `inventory`
  (`reservation_*`, `transfer_*`, `preorder_allocated`: the unit is under another key); `orders`
  (`payment_recorded`); `invoices` (`document_accepted`, `_rejected`, `_cancelled`, `_corrected`); `ledger`
  (`payment_refunded`); `shipping` (`cod_discrepancy_resolved`); `compliance` (`website_updated`,
  `website_status_changed`); `automations` (`run_failed`); `auth` (`api_key_revoked`, `api_key_approved`,
  `memberships_changed`, `user_roles_changed`).
  Attach such rules to the root unit to keep them running.
- Event `mail.delivery_failed` carries `enhanced` (the SMTP enhanced status) and `hard` (the address
  itself does not work); the newsletter suppresses a subscriber only when `hard` is true, so a sending
  misconfiguration no longer empties its lists. An event without `hard` (queued before the upgrade, or
  from a module following the older contract) only marks that mail failed.
- The `kernel.api_requests` plan quota no longer counts requests refused with 429 (rate limit per tenant
  or the plan's own checks), and once a tenant's quota is used up only its own signed-in callers are
  refused — MCP tool calls included (they now get `quota_exhausted` like REST); a failed authentication is remembered for the rest of the request instead of being tried
  again (and counted against the API key's limit again).
- Multi-tenant mode: `kernel.public_url` and mail link settings (`<module>.link.*`) must be an `https`
  address, on the default port, on a domain the tenant has verified (or the platform's own host).
  Other values answer `422 kernel.public_url_not_allowed` / `kernel.link_host_not_allowed`; a value
  stored before is kept but ignored (mail uses the server's links) and flagged with
  `problem: kernel.public_url_unverified` / `kernel.link_unverified` in `GET /api/v1/kernel/settings`.
  **Action needed:** verify the domain (`POST /api/v1/kernel/domains`) before setting
  `kernel.public_url`. Single-tenant mode keeps the previous rule; a new `kernel.public_url` there
  must be `https` except on `localhost` / `127.0.0.1`.
- Operators: `autoxide migrate up --all` (and the API run of placement migrations) no longer stops at the first tenant
  database that fails: every placement is tried, each failure is named, and the command exits with code 1. The
  failed placement stays `behind` (its tenants get 503) until a later run succeeds. The API run now records the
  real cause for each failed placement instead of a generic "internal error".
- Only one process migrates tenant databases at a time, whichever way it starts (the command line, the API run,
  tenant moves): they share a lock of their own, separate from the main database's, so a server that starts never
  waits for a long run over the tenant databases, and a command-line run shows up in the list of migration runs.
  A run left unfinished by a process that stopped is closed as `failed` by the next one instead of blocking every
  new run, and a tenant database it left `migrating` is picked up again.
- `AUTOXIDE_MIGRATE_ON_START=true` now also migrates every tenant database: the main one before the server opens its
  port, the others in the background as a migration run. `compose.yml` and the Kubernetes manifest run
  `migrate up --all`.
- Docs: how to clear a payment in `needs_review` (resolve its `amount_mismatch` item) in the shop guide
  and the OpenAPI text of `GET /api/v1/ledger/payments/{id}`.

### Removed

- Error code `tenant_move_modules_off` (409 on moving, splitting or merging a tenant that has data of a
  turned-off module): the situation no longer exists, since the tables of turned-off modules now travel with
  the tenant. Clients that handled this code can drop that branch.

### Fixed

- Cancelling an e-invoice already sent to the tax authority is refused with `409 invoices.einvoice_not_cancellable`
  when the seller's tax jurisdiction forbids it (Vietnam since 2025-06-01, Decree 70/2025/ND-CP — tax pack rule
  `einvoice.cancel_after_submission`, pack `vn` version 3), pointing to an adjustment or a replacement. Before, every
  cancellation through SePay failed with `not_supported`. An e-invoice the tax authority rejected is cancelled locally.
- Order documents (`GET …/orders/me/orders/{id}/documents` and the staff and guest variants) have
  `differs_from_order`: `true` when the tax of an invoice line, or the invoice total, differs from what the order
  settled by more than one minor unit per line (two for a line partly cancelled; e.g. when the VAT rate changed between ordering and invoicing), and
  always for an order mixing tax-inclusive and tax-exclusive prices, which one invoice cannot carry exactly.
- The invoice of an order priced without tax now carries the shipping fee at its pre-tax amount: the order treats the
  shipping fee as tax-inclusive, and before the invoice added the tax a second time. The invoice total can still
  differ from the order total by one minor unit from rounding the shipping tax again.
- Hiding a product review in `orders` now asks the legal rule `moderation.hide_reasons` (module `compliance`) through
  `ModerationPolicy`, which moved to `autoxide_kernel::moderation` (still re-exported by `autoxide_compliance::api`);
  a reason a tenant added to its own list can no longer hide a review.
- Voiding a billing period of `plans` whose e-invoice cannot be cancelled issues a full decrease adjustment instead
  (once, reference `plans:<period>:void`). Adjustments and replacements, also when their draft is edited, are taxed
  at the date of the invoice they correct. A tenant whose jurisdiction has no `moderation.hide_reasons` rule is not
  limited when hiding reviews.
- Cancelling an already cancelled document again now finishes the ledger reversal if it failed the first time
  (exactly one reversal, also under concurrent calls). Voiding a billing period whose invoice was already
  replaced or corrected by another document logs a warning instead of retrying.
- Refusing to hide a review for a reason the legal rule does not allow names the `orders` reason sent and the allowed
  `orders` reasons.
- OAuth: a code exchange or refresh that runs while the same approval is being revoked (another use of the same refresh
  token, or the person revoking) no longer issues new tokens after the revocation; it answers `invalid_grant`, and no
  token of a revoked approval is kept.
- Module `auth`: when creating an account through a sign-in provider fails half-way (for example the plan's staff
  limit is reached), the account just created is removed instead of being left without a role or a link. Saving a
  sign-in provider whose default role you cannot give now says how to go on (ask someone who can give the role, or
  remove the default role), and the sign-in callback documents `auth.oidc_default_role_unavailable`.
- `POST /api/v1/compliance/purposes`: the per-tenant limit `AUTOXIDE_COMPLIANCE_PURPOSES_TENANT_MAX` is exact
  under concurrent requests (the count and the insert run in one write transaction, serialised per tenant); before,
  several purposes created at the same moment could go past it.
- Lists check the caller's permission before their paging parameters: a caller without the permission now gets
  `403 permission_denied` instead of `422` for a bad `limit` / `cursor` / `order` on `GET /api/v1/auth/all-api-keys`,
  `/auth/guardrails`, `/auth/users/{id}/passkeys`, `/bookings/bookings`, `/bookings/services`, `/bookings/resources`,
  `/catalog/collections`, `/compliance/kyc/profiles`, `/content/entries/{id}/translation-requests`, `/files`,
  `/invoices/series`, `/invoices/mandates`, `/invoices/documents`, `/ledger/books`, `/ledger/accounts`,
  `/ledger/accounts/{id}/lines`, `/ledger/entries`, `/ledger/periods`, `/ledger/holds`, `/ledger/payouts`,
  `/ledger/bank-accounts`, `/ledger/exchange-rates`, `/ledger/payments`, `/ledger/exceptions`,
  `/ledger/reconciliations`, `/menus`, `/orders` and `/orders/carts`.
- `GET /api/v1/kernel/records/{kind}/{id}/usages`: the description now says that records of a module without a paged
  usage lookup of its own are ordered by a stable key, not newest first.
- Lists check the caller's permission before their paging parameters: a caller without the permission now gets
  403 `permission_denied` instead of 422 for a bad `limit` / `cursor` / `order` on `GET /api/v1/media`,
  `/media/folders`, `/media/tags`, `/content/entries`, `/content/entries/{id}/schedules`, `/content/menus`,
  `/content/placements`, `/content/templates`, `/bookings/exceptions` and
  `/notifications/templates/{kind}/{channel}/{locale}/versions` (more lists follow).
- `GET /api/v1/reporting/kinds` and the MCP tool `reporting.kinds` list each report kind once; a kind a module
  declared on two events used to appear twice.
- SMS templates per tenant: when the tenant's template cannot be read (database error), the one-time code is
  sent with the default text (and a warning is logged) instead of failing after the code was stored.
  `autoxide_kernel::sms::tenant_sms_text` now returns `Option<String>`.
- Amounts and quantities sent by a caller no longer crash a request with a server error when they
  are near the limits of a 64-bit integer: stock adjustments, loyalty point adjustments (now capped at
  one billion points either way), closing a POS shift, COD statement imports, parcel splits, return
  receipts, shipment weights, shipping rate tiers and GHN bookings answer 422 or cap the value.
- Money in the wrong currency is no longer counted as the record's currency: store credit only pays
  orders in its own currency, the counted cash of a POS shift must be in the shift currency
  (`orders.cash_currency_mismatch`), a COD statement line in another currency is a mismatch, and a
  payment received in another currency than its order is refused instead of being added to the
  order's paid amount.
- TypeScript SDK: `ProviderRequest.realm` is now `"staff" | "customer"` (it was intersected with an object type, so no
  value could be assigned) and `CatalogPriceInput.amount` is the plain `Money` shape. The OpenAPI document no longer
  describes these two fields as both a string or object and an object, and `cargo xtask check` now rejects that shape
  (D-20261127-inline-field-docs).
- Stopping the server (SIGTERM) right after heavy traffic no longer keeps the process alive until every pending
  event is delivered: the event dispatcher and the job worker now check for the stop signal between passes even
  while work is waiting. Undelivered events and unclaimed jobs stay in the database and are handled by the next run.
- Creating a content entry or a product whose slug is generated from its title no longer scans every row with the
  same language on PostgreSQL: the free slug is looked up in groups of candidates (`slug`, `slug-2` … `slug-20`,
  then the next group), which uses the unique index on SQLite and PostgreSQL alike. Entries or products created at
  the same time with the same title each get their own slug instead of one of them failing with `slug_taken`.
- Stock now leaves the warehouse when an order's goods reach the buyer: `inventory` writes the `sale` lines on
  the new event `orders.fulfillment_delivered` (one shipment) and on `orders.order_delivered` (now with
  `after.delivered_lines`), so `on_hand` and `reserved` drop, the reservation becomes `fulfilled` and the order's
  `fulfillment_status` becomes `fulfilled` (`partial` once some units of a split order were delivered). Before,
  nothing issued the stock: `on_hand` never went down after a sale (found by the release-candidate trial, UT-1).
  Each event line carries `delivered_quantity` (units of the line delivered so far) and stock is issued up to that
  total, so events arriving again, late or out of order, or after a manual `fulfil` when the parcel left, issue
  nothing more. Serial-tracked units issue with the serials recorded on the order line, each from the warehouse
  holding it; units still without serials stay reserved until they are recorded (new event
  `orders.line_serials_recorded`). Because the goods are gone, this path may take units of an expired lot and
  issues units whose reservation the system had released (hold expired, payment failed) — both logged; a
  reservation released by staff is never issued again. A delivery that cannot be issued is logged with its error
  code and counted in `inventory_delivery_unissued_total`; reconcile it by releasing the hold and recording an
  adjustment. **Upgrading:** orders delivered before this version keep their reservation `confirmed`; reconcile
  them the same way (see "Reservations (for orders)" in `docs/INVENTORY.md`).
- Tax and invoice dates follow the seller's tax jurisdiction, not UTC: the tax point of an order and the issue
  date of an invoice are the calendar day in Vietnam time (`Asia/Ho_Chi_Minh`) for a seller in jurisdiction
  `VN`. Before, an order or invoice made between 00:00 and 07:00 Vietnam time carried the previous day — on
  1 January 2027 that would still apply the 8% VAT that ends on 31 December 2026. New `TaxEngine::tax_date`;
  the bundled tax pack `vn` version 2 adds the rule `tax_date.time_zone` and cites Resolution 204/2025/QH15
  and Decree 174/2025/ND-CP for the 8% VAT.
- Same tax date everywhere a date is inferred: ledger entries without an explicit date (order revenue, output VAT,
  marketplace withholding) are dated in the tax jurisdiction's time zone; a draft invoice computed on another
  day is re-taxed when issued; adjustments and replacements tax at the date of the invoice they correct; the MCP
  tool `tax.rates` defaults to today in the jurisdiction's time zone. `autoxide doctor` warns about an imported
  tax jurisdiction without a time zone rule. New error `invoices.draft_changed` (409) when a draft is edited
  while it is being issued.
- Module `tax`: for tax-inclusive prices, rounding no longer produces a negative tax, or a non-zero amount for a
  0% rate or a per-unit tax whose quantity is 0, in the document totals or on a line. For documents without
  per-unit taxes, the rounding remainder still goes to the last taxed stage and the last taxed column still takes
  each line's remainder; only when that would go below zero (or land on a 0% stage) is it moved to an earlier stage,
  or swapped between lines, keeping every line total and every column total exact. Such documents that were already
  free of those amounts compute exactly as before; those that change, by one or a few minor units per stage, are
  chains with a 0% stage after a taxed one (`[k%, 0%]`), chains of two or more taxed stages where the last stage
  rounded to less than the remainder to absorb (for example `[65%, 10%, 10%]` on a total of 5), and multi-line
  groups with two or more taxed stages where a line used to receive a negative tax. Documents with per-unit taxes
  follow the per-unit entry. A stored document in one of those cases that is recomputed can differ from its stored
  figures.
- Module `tax`: a per-unit tax is now split across the lines of a document by each line's quantity, not by its
  amount, so a line with quantity 0 no longer carries part of it — for tax-exclusive and tax-inclusive prices.
  When a chain includes a per-unit tax, the net and the other taxes of each line follow that line's own figures
  too (for example, a percent tax after a per-unit tax is split by each line's amount plus its per-unit tax). For
  tax-inclusive prices the rounding remainder now goes to a percent stage before a per-unit stage, so the per-unit
  total stays at the unit amount times the quantity; a line whose amount is lower than the per-unit taxes it
  includes is rejected (`range` on `lines[i].amount`), and a document is rejected only when its per-unit taxes do
  not fit in the lines that have a quantity. Documents without per-unit taxes compute exactly as before; documents
  with per-unit taxes on several lines, or whose rounding remainder fell on a per-unit stage, can change.
- Module `tax`: a tax pack is rejected when a per-unit amount is negative, a rate is above 1000%, or a withholding
  rate is above 100%.
- A tenant domain setting (`auth.passkey_rp_id`) also refuses a name whose last label is a hex number
  (`shop.0x7f`), which browsers read as an IPv4 address; the error message says IP addresses are not
  accepted.
- Mails of the `support`, `compliance`, `inventory` and `notifications` modules, and links to new posts
  in newsletter mails, no longer point every tenant at the server-wide site address.
- `autoxide-testkit`: `TestApp::statements` counts only the SQL statements of the measured work, never those of a
  background task that runs at the same moment, so a statement-count test no longer turns red at random.
- Module `plans`: a billing period is marked paid only by a payment collected at the operator tenant;
  a `ledger.payment_succeeded` from any other tenant (a sandbox included) is ignored.
- Module `ledger`: one rule for money arriving late (after the deadline or after the partner reported the
  payment failed) on every path: a statement line or a reconciliation item can now record money for a
  `failed` payment (it was refused with 409), and a bank transfer arriving after the deadline is no longer
  counted as a clean match. Refunds answered with 409 or 429 stay `pending` and are sent again instead of
  being marked `failed`, in `ledger` and `orders` alike.
- Module `orders`: a guest checkout, guest cancel, guest address change or `payment-link` sent again
  with the same `Idempotency-Key` now answers with `Idempotent-Replayed: true`, as documented.
- Module `orders`: `payment-link` after the partner reported the collection failed starts a new
  attempt (new `payment_id`, `status_token` and `ledger_payment_id`; the old payment becomes
  `superseded`) instead of returning the dead link. If the partner still collects the old attempt,
  the money is refunded through the partner once, and `orders.payment_recorded` notes it.
- Module `ledger`: money collected for a payment the partner had reported failed opens a `late_payment`
  item in the reconciliation queue, as money arriving after the deadline already did.
- Module `ledger`: a `late_payment` item closes on its own (`resolved`, resolution `refunded`) once the
  payment is refunded in full through the partner, so the queue shows only payments to refund by hand.
- Module `ledger`: money collected after a payment's deadline opens a `late_payment` item even before the
  expiry job has marked it `expired`; a refund the partner refuses becomes `failed` and frees the amount
  it held.
- Module `orders`: an automatic refund of a late payment that the partner refuses no longer retries
  forever; the `late_payment` item tells the operator to refund by hand. A balance link replaced by a new
  one is `superseded`: if the partner still collects it, the money is refunded instead of counted.
- Module `orders` and `ledger`: one rule for late money. The order decides whether money that arrived after
  the deadline (or after the partner reported the payment failed) is kept or refunded; when the order
  goes on, the payment's `late_payment` item now closes on its own (resolution `kept`) instead of asking
  the operator to refund an order in delivery. New `Ledger::keep_late_payment` (default: does nothing).
- Module `ledger`: a refund no partner can make (no partner configured for the payment, such as a bank
  transfer, or the partner does not refund it) also opens a `refund_failed` item, once per `reference`,
  while money is left to refund. A mistake in the request itself (more than what is left, another
  currency) only answers the error.
- Module `orders`: `payment-link` racing the order's deadline answers `orders.payment_expired` (not
  `orders.payment_method_unavailable`); the refund endpoints document the 409 / 429 answers that keep a
  refund `pending` to send again.
- `DELETE /api/v1/conversations/calls/{id}/recording` and the recording retention job no longer forget a recording that
  is still kept by a voice provider whose connector is off: they answer `503`
  `conversations.voice_provider_unavailable` without deleting anything, and the job retries the call once the
  connector is on. Other expired recordings, and other tenants on the same database, are still purged in the same run.
  Deleting an account while that connector is off no longer blocks the `auth.user_deleted` event: messages and
  callback requests are anonymised and the stored copy of the recording is deleted at once, while the recording at the
  provider is handed to the retention job, which deletes it once the connector is on
  (D-20261127-voice-recording-provider-off).

### Security

- Automation rules pause (reason `owner_access_revoked`) when the account they run as is locked out, recovered by
  email, has every session revoked with a password change, or is disabled or deleted; a person with the right
  permissions must check and enable them again. Whenever a rule stops being `active` (any pause, disabled), its runs
  still waiting end with `automations.rule_not_active`; a run that started before the rule was edited or enabled again
  stops with `automations.rule_changed` instead of finishing old actions under the new person responsible. This also
  happens when the owner changes their password and signs out everywhere. Rules created, edited or enabled through a
  signed-in session can no longer use a permission their author did not have at that time, even if the account gains
  it later (the limit is by permission name; rules created with an API key already worked this way).
  **Action needed:** rules saved before this release have no such limit until someone edits or enables them again;
  review and re-enable the rules that matter.
- New kernel event contract `autoxide_kernel::accounts::ACCESS_REVOKED` (`auth.access_revoked`), emitted by `auth`
  whenever every way into an account is cut.
- Passwords follow NIST SP 800-63B-4: a new password must be 15 to 128 characters (was 12) and must
  not be on a list of about 56,000 common or breached passwords (15 characters or more) that ships
  inside the binary (checked offline and case-insensitively). Every way of setting a password checks it: sign-up,
  administrator and `autoxide user create`, first password, change, reset and accepting an
  invitation. A refused password gets `422` `validation_failed` with field code `common_password`.
  **Upgrade note:** existing passwords keep working, the rules apply only when a password is set;
  clients that check the length themselves should use 15, and a tenant's
  `auth.password_min_length` of 12 to 14 now counts as 15 (it is still shown as stored). A
  bootstrap administrator password (`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` or `…_FILE`) and scripts
  that call `autoxide user create` must follow the new rules too: with a password of 12 to 14
  characters, or one on the list, `autoxide serve` stops at startup because it cannot create the
  first administrator, and `autoxide user create` refuses the account.
- `Strict-Transport-Security` is on by default in production: when `AUTOXIDE_HTTP_PUBLIC_URL`
  starts with `https://` and `AUTOXIDE_HTTP_HSTS_SECONDS` is unset, responses carry
  `max-age=31536000`. Development (`http://` or no public URL) sends none. **Upgrade note:** set
  `AUTOXIDE_HTTP_HSTS_SECONDS=0` to keep it off, for example while some clients still reach this
  host over plain HTTP.
- Module `content`: public text search (`GET /api/v1/content/public/posts?q=`, the word part of
  `GET /api/v1/content/public/search`, and content suggestions in the shared search box) uses a word index (the new
  table `content_published_words`, the same on both databases) instead of scanning every published entry.
  Each search is limited to the posts shown on the caller's website. The database stops a search statement
  after 2 seconds, or as soon as the request is cancelled (`503 content.public_search_timeout`).
- Content search also loads each meaning index once when several searches ask for it at the same time.
- A public search whose meaning part was cut short no longer uses up the tenant's per-minute budget.
- The CPU work of a cancelled search stops with it.
- Module `auth`: disabling an account (over REST or with SCIM `active: false`), and every path that locks an account
  out, now also revokes the SCIM tokens the account created and stops sign-in providers it configured from linking
  external identities to existing accounts automatically (existing links keep working). A sign-in provider no longer
  links automatically once the person who configured it lost `auth.oidc.manage`. Before, these kept the power of the
  account's later permissions, and enabling the account again brought SCIM tokens back.
- **Action needed:** create the SCIM token from a separate staff account whose email the identity provider does not
  manage. Changing that person's email or disabling them revokes the token the provider is using, and syncing stops
  with `401` (for example when the company moves to a new email domain). After disabling the person who configured a
  sign-in provider, save the provider again from another administrator's account to restore automatic linking.
- Module `auth`: a sign-in provider that gives new accounts a role (`default_role_id`) is checked on every save
  (whoever saves it must be able to give that role) and again at each sign-up: the person who last saved it must
  still be active, hold `auth.oidc.manage` and be able to give that role, or sign-up is refused with
  `auth.oidc_default_role_unavailable`. Recovering an account by email, changing the password with "revoke other
  credentials", and deleting an account also revoke the SCIM tokens and sign-in provider role of that account.
- **Action needed:** sign-in providers with a default role that were saved before this version, or whose configurer
  was disabled, refuse new sign-ups until an administrator saves the provider again.
- Module `auth`: managing API keys follows the credential the request carries, over REST and the MCP tools alike.
  A password session manages every key of its user. An API key lists and revokes only itself: another id answers
  `404`. An OAuth token lists no key and revokes none. Rotating a key needs a password session, checked before the
  key is looked up.
- Revoking a key with `auth.api_keys.manage` (`DELETE /api/v1/auth/all-api-keys/{id}`) needs every permission of the
  key's owner, unless the owner does it from a password session (`403 auth.target_has_more_permissions`).
- `GET /api/v1/auth/me/passkeys` needs a password session (`403 auth.session_required`).
- Managing roles now follows one rule everywhere: you can only give or take away what you have yourself. A role
  you give or take away (`PUT /api/v1/auth/users/{id}/roles`, `PUT /api/v1/auth/users/{id}/memberships`, the MCP tools
  `set_user_roles` and `set_memberships`) must only have permissions you hold as widely, for anyone including
  yourself; taking a role away, or deleting it (`DELETE /api/v1/auth/roles/{id}`, tool `delete_role`), also needs
  every permission the role bans, since lifting a ban widens access. Editing a role (`PUT /api/v1/auth/roles/{id}`,
  tool `replace_role`) can no longer add, widen or unban a permission the editor lacks, nor turn off `requires_mfa`
  of a role the editor could not give. Holding `auth.roles.manage` no longer lets someone make themselves an
  administrator. An administrator with every permission and no API key fence or banned permissions can still do all
  of this; one whose own permissions are limited (a fenced API key, a role that bans something) is held to the
  same rule.
  **Action needed:** people who manage roles without holding everything they hand out may now get 403
  `auth.role_beyond_you` or `auth.permission_beyond_you`; give such changes to an administrator, or give the manager
  the permissions involved.
- Module `compliance`: SMS sign-in codes follow NIST SP 800-63B-4.
  - A code is valid for at most 10 minutes: `AUTOXIDE_COMPLIANCE_OTP_TTL_SECONDS` now accepts 60 to 600, and a
    larger value is refused at start.
  - Wrong codes in a row for a number are counted with no time window, and a right code resets the count. From 90
    wrong codes the number is locked (`403 compliance.otp_locked`) for clients that never signed in with it; from 100,
    for every client.
  - A locked number is unlocked when its owner verifies it again from a signed-in account, or by an administrator.
    The administrator path uses the new permission `compliance.phone_locks.manage`,
    `POST /api/v1/compliance/phone-locks/unlock`, the MCP tool `compliance.unlock_phone`, and
    `autoxide task compliance.unlock_phone`. Each unlock is written to the audit log.
  - A right code closes the number's other open sign-in codes.
  - Codes per hour are counted per number and client, so strangers using up their share no longer stop the owner from
    receiving codes.
  - New caps against SMS floods: `AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR` (default 5, all clients) and
    `AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_DAY` (default 20, counted separately for sign-in codes and for phone
    verification codes).
  - `AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY` now accepts at most 100 (before: 1000); a value from 101 to
    1000 is refused at start. Phone verification codes are under this daily cap too.
  - An administrator unlock only acts on a number that is locked, and it also restarts the daily cap on wrong codes.
  - The daily cap on wrong codes for all clients is its own setting,
    `AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_ALL_CLIENTS_PER_DAY` (default 20, at most 100), instead of five times the
    per-client limit.
  - A client (one IPv4 address, or one IPv6 /64) that signed in with the number in the last 90 days does not count
    toward the all-clients caps.
- Per-address limits now count one client as one IPv4 address or one IPv6 /64 block, instead of
  the exact IPv6 address: one-time SMS codes (`compliance` sign-in and phone verification, `bookings`
  guest codes), guest order lookup in `orders` and the email + address login lock in `auth`. Before,
  a client owning an IPv6 /64 could rotate addresses and make the shop pay for many SMS. A new
  kernel helper `autoxide_kernel::throttle::address_key` builds such keys, and `cargo xtask check`
  rejects keys built from a raw address.
- Phone sign-in codes: wrong codes now count per phone number and per client (IPv4 address or
  IPv6 /64) of whoever asked for the codes, with a cap five times higher across all clients. A stranger can no longer lock
  someone else's number for a day with two SMS; guessing a code is still capped per number.
  `AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY` keeps its name and default.
- Counter sales (`POST /api/v1/orders/pos/sales`): payments that add up beyond the storable range
  return 422 `money.overflow` instead of a server error, and a payment in a currency other than the
  shift's returns 422 `orders.payment_currency_mismatch` instead of being recorded as the shift's
  currency.
- Web push subscriptions (`POST /api/v1/me/push-subscriptions`) refuse endpoints on internal hosts
  (loopback, private networks, link-local such as cloud metadata, `localhost`). The `WebPushSender`
  contract now states that senders must connect only to public addresses.
- Records can no longer be attached to an organization unit that does not exist in the tenant
  (a made-up id, or another tenant's unit) by a caller with a tenant-wide permission: the shared
  permission decision now checks the unit against the tenant's tree and answers 403
  `org_out_of_scope`, as for a unit outside the caller's scope. This covers every endpoint and MCP
  tool that checks a permission at a unit (menus, products, POS shifts, per-unit settings, ledger,
  shipping, content, invoices…). Catalog import/export, product drafts from images, content campaign
  drafts, the public cart and the public restock alert answer 404 `org_not_found` for an unknown
  unit. A sandbox created with an unknown `role_id` no longer falls back to the `admin` role.
  New kernel helpers: `OrgTree::contains` and `OrgTree::ensure_exists`.
- Security and performance test of November 2026 on a running release build (SQLite and PostgreSQL, two
  tenants, every REST operation and MCP tool): report, machine-readable case matrix and the scripts to run it
  again in `docs/security/pentest-2026-11/`. No high or critical finding; the findings and
  where each one was fixed are listed in the report.
- A caller without any of an endpoint's permissions now gets 403 `permission_denied` before anything else is
  checked: before the request body is validated, before `If-Match` is required, and before the record is looked
  up. Callers without access no longer learn which fields are wrong, which endpoints need an `ETag`, or which
  records exist.
- `x-permissions` in the API document now lists every permission an endpoint accepts (18 operations of
  `inventory`, `kernel` tenant exports, `notifications`, `content`, `customers` and `support` were missing one).
- Module `content`: public categories and tags (`GET /api/v1/content/public/terms` and
  `GET /api/v1/content/public/terms/{taxonomy}/{slug}`) only show a term that at least one entry shown on the
  website carries — not one used only by drafts, by entries hidden while a report is handled, or by another
  website of the tenant (PT-11). A menu item pointing to an empty category leads to a 404 until a post carries it.
- Module `analytics`: a new daily limit per network block, `AUTOXIDE_ANALYTICS_EVENTS_PER_DAY` (default 20000), on
  top of the per-minute one, bounds how much one network can skew the reports (PT-12).
- Module `newsletter`: the daily cap on confirmation mails counts per mailbox: letter case, a `+tag` after the name
  and dots in a Gmail name no longer give extra mails (PT-18).
- Module `auth` (SCIM): changing a linked account through a SCIM token also requires the token's creator to be able to
  grant each role the account holds at its unit, not only to have the same permission names (PT-19).
- Public content search (`GET /api/v1/content/public/search`) can no longer slow down the whole server: each
  server process runs at most `AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY` (default 8) public searches at once
  (`429 content.public_search_busy` past it; a search keeps its place until its work has really finished), one
  client address may search `AUTOXIDE_CONTENT_PUBLIC_SEARCH_PER_ADDRESS_PER_MINUTE` times a minute (default 20,
  `429 content.public_search_rate_limited`; a refusal because the server is busy does not count), and a search
  that has not answered after 3 seconds gets `503 content.public_search_timeout`. When the embeddings provider is
  slow, search by meaning is skipped after 1.5 seconds and the results match words only.
- Module `auth`: a SCIM token, and the SCIM group mappings, can no longer give, keep or take away more than the person
  responsible holds (2026-11 security review, P-7). Before, someone holding only `auth.scim.manage` could use a SCIM
  token they created to give accounts a role that a group mapping made by an administrator grants (including
  `admin`), delete accounts with more permissions than their own, and remove an administrator's group mappings.
  Now adding or removing members of a mapped group, deleting a group, deleting or changing a SCIM user with more
  permissions, and deleting a group mapping all check the token creator's (or the caller's) current permissions and
  answer `403` (SCIM error body; REST: `auth.role_beyond_you`) without changing anything.
- **Action needed:** a SCIM token's power follows its creator at the time of use. Create the token from an account
  that holds every role your group mappings give, and **rotate it when its creator leaves or loses roles** —
  otherwise removing people from groups and disabling leavers fails in the identity provider with `403`.
  `GET /api/v1/auth/scim/tokens` now shows `creator_status` (`active`, `disabled`, `deleted`, `missing_permission`)
  for each token.
- `POST /api/v1/auth/scim/group-mappings` now lists the members who received the role (`granted_user_ids`). A group
  without rules can be filled by anyone holding a SCIM token: check its members before mapping it to a powerful role.
- The API documentation page (`/api/docs`) allows only the pinned Scalar script file in its
  Content Security Policy, not every file on the CDN; styles and fonts no longer come from the CDN
  (L-9 of the 2026-11 security review).
- The HTTP server keeps at most `AUTOXIDE_HTTP_MAX_CONNECTIONS` connections open (default `4096`,
  `0`: no limit); over it new connections wait instead of exhausting file descriptors. A connection
  that sends nothing at all is closed after 30 seconds, like a slow request header (L-10).
- Responses from outside providers (AI, payment, shipping, SMS, e-invoice) are read up to
  `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` (default 16 MiB); a larger answer fails the call as if the
  provider were unreachable (I-2).
- CI and `gate.sh` run the `gitleaks` image pinned by digest, from one place
  (`.github/gitleaks/Dockerfile`) that Dependabot updates (I-5).
- Module `auth`: `POST /api/v1/auth/me/password` takes `revoke_other_credentials`; `true` also removes every
  API key, passkey and external sign-in link of the account, and any pending password-reset link, as a
  password recovery does (L-7 of the 2026-11 security review). Without it they keep working, as before.
- Module `ledger`: a payment's `return_url` must be on one of the tenant's own addresses: an `https://` address
  on a verified domain, or an origin listed in the new tenant setting `ledger.payments.return_origins`. Any
  other address is refused (field error `ledger.return_url_not_allowed`; through checkout and `payment-link`
  of `orders`: `orders.return_url_not_allowed`), so a payment link cannot send the buyer to an outside site
  after paying (P-5). The partner receives the address as checked, in its normalized form. **Action needed:** a shop that sends `return_url` lists its
  website's origin in `ledger.payments.return_origins` (or verifies its domain) before upgrading.
- Tenant domains: a domain another tenant has only claimed (`pending`) no longer blocks you for 7 days. Several
  tenants may wait on the same domain; the first to verify it gets it, and the others' claims turn `failed`
  with the reason (P-4 of the 2026-11 security review).
- Module `automations`: a rule of an organization unit other than the tenant's root starts only for events of
  that unit or its branch (the event's `org_id`); events naming no unit reach only tenant-wide rules (L-8).
- Module `orders`: a `return_url` that is not an http(s) URL is reported as `orders.return_url_invalid`, apart
  from `orders.return_url_not_allowed` (an address that is not the shop's).
- HTTP server: an open WebSocket counts towards `AUTOXIDE_HTTP_MAX_CONNECTIONS` for as long as it stays open, and
  a connection that has sent nothing yet no longer delays a graceful shutdown (L-10 follow-up).
- The permission gate now requires a signed-in caller for every operation marked `x-permissions: []` (any signed-in
  caller), before the handler runs, even when the handler itself does not read the caller. Before, such an operation was
  protected only if its handler took the caller as input.
- The `kernel.api_requests` plan quota counts only signed-in callers in their own tenant: an anonymous
  request naming a tenant (`Autoxide-Tenant`, `Host`) no longer uses up that tenant's quota.
- `kernel.public_url` and mail link settings no longer accept another tenant's verified domain
  (`422 kernel.public_url_not_allowed` / `kernel.link_host_not_allowed`), nor a domain the tenant
  lost (revoked, or failed its DNS recheck) until it is verified again. When a domain is revoked, fails
  or moves to another tenant, mail links stop going there — on other servers within
  `AUTOXIDE_TENANCY_CACHE_SECONDS` (default 10 seconds).

### Breaking (Rust)

- `autoxide-compliance` — pub trait removed or renamed (`trait_missing`)
- `autoxide-kernel` — enum marked #[non_exhaustive] (`enum_marked_non_exhaustive`)
- `autoxide-kernel` — pub fn removed or renamed (`function_missing`)

## [0.19.0] - 2026-11-24

### Added

- `cargo xtask coverage-api [--run]` lists every endpoint in `docs/openapi.json` and every MCP tool in
  `docs/mcp-tools.json` that no test calls successfully; the testkit records calls when `TEST_API_COVERAGE`
  names a directory.
- Compatibility policy for 1.0 (`docs/COMPATIBILITY.md`, with a Vietnamese copy): what stays stable across releases — the REST API and OpenAPI, error codes, settings, migrations, MCP tools, events, the documented CLI, the TypeScript SDK and the Rust API for modules — and how each one may change; experimental modules and other unstable parts are listed as not covered.
- Long-term support: `SECURITY.md` now says which releases get security fixes after 1.0 (the latest minor; the previous minor for 3 months after a new minor; the last minor of the previous major for 6 months after a new major).
- `cargo xtask semver` checks the public Rust API of the `autoxide` crate and of every core and official module, not only `autoxide-kernel` and `autoxide-testkit`; `--changed <rev>` limits it to the crates whose public files changed. CI runs it on pull requests that touch a public Rust API (a warning before 1.0, a failure from 1.0).
- `content`: AI page builder — `POST /api/v1/content/entries/{id}/ai/compose` builds a page's block layout from a
  description and `…/ai/edit` changes it in words; both run in the background, go through the same layout checks as
  a person's (retried at most twice with the errors), and end as a draft marked `ai_assisted`, never published.
  `GET …/ai/thread` keeps the conversation with the revision before each change to undo it.
- `content`: campaign drafts from a promotion — `POST /api/v1/content/campaign-drafts` (and MCP tool
  `content.create_campaign_drafts`) drafts, in the background, a landing page built from blocks, a text banner linking
  to the promotion and an advertising `newsletter` campaign; each is a draft in its own module, never published or sent.
  Numbers in the copy must come from the promotion. New plan limit `content.ai_page_generations` (monthly) counts every
  AI page compose / edit and every campaign draft set.
- `content`: custom content types (team, projects, branches…) — `/api/v1/content/types` (permission
  `content.types.manage`); their fields are custom fields of target `content.type.<key>`; entries are created with
  `POST /entries` (`kind: "custom"`, `type_id`) and keep drafts, history, translations and SEO; types with pages
  publish at `/<path_prefix>/<slug>`; `GET /public/types/{key}/entries` lists them publicly. Switching a type off
  takes its entries off the website.
- Kernel: `CustomFieldTarget::with_subtypes()` lets a module accept custom fields on record types it creates at run
  time (`<target>.<key>`).
- `content`: website header and footer as block layouts with draft and publish (`/api/v1/content/site-regions`),
  per language, inherited down the organization tree, optionally per theme variant; and
  `GET /api/v1/content/public/site` — one public call for what every page shares (theme tokens with the running
  variant, decoration, header, footer, legal footer, other modules' parts), cached until the theme changes next.
  Modules plug their part in through `content::api::SiteExtensions`.
- `content`: website health checks now run every day for every website, and count missing addresses asked through
  `GET /public/resolve` (per day, nothing stored about the visitor) to suggest redirects (`not_found_path`, setting
  `AUTOXIDE_CONTENT_SITE_HEALTH_NOT_FOUND_MIN_HITS`). New MCP tools for the page builder: `content.list_blocks`,
  `get_page_layout`, `update_page_layout`, `list_theme_variants`, `save_theme_variant` (always a draft),
  `list_types`, `save_type`, `compose_page`, `edit_page`, `site_health`.
- `content`: website health check — `POST /api/v1/content/site-health/{org_id}/run` finds missing SEO
  descriptions, duplicate titles, images without `alt`, broken links inside the site, embedded records that are no
  longer public and pages whose countdown is over, each with how to fix it; `GET /site-health` reads the last check,
  and the work inbox counts the problems (`content.site_health`).
- `content`: custom content types, second part — a routable type can have a ready-made entry page
  (`detail_layout`, with block `content.entry_field` showing a field of the entry being viewed; `GET /public/resolve`
  returns it as `detail`); block `content.type_list` lists a type's published entries as cards on any page;
  `GET /public/types/{key}/entries` filters on published values of public filterable fields with
  `cf.<key>=<op>:<value>`; `POST /api/v1/content/types/ai/suggest` drafts a type and its fields with AI (nothing is
  saved); plan feature and limit `content.custom_types`.
- Module `orders`: a buyer can start the payment of an order again without the shop's staff, when it
  could not be started at checkout or its link expired — a guest with the `Order-Token` header
  (`POST /api/v1/orders/public/orders/{id}/payment-link`) or a signed-in buyer
  (`POST /api/v1/orders/me/orders/{id}/payment-link`). Only for an order still waiting for payment
  (or whose balance was asked), with an optional new `return_url`, safe to retry with the same
  `Idempotency-Key`, and at most 10 times an hour per order (`orders.payment_retry_too_many`).
- Module `orders`: when the payment partner refuses to start a payment at checkout, the payment action
  (`kind = none`) now carries `error` with a stable `code` and a `message` saying what to fix, in the
  caller's language. The checkout still answers `201` as before.
- Guide for module developers: adding blocks for pages built from blocks (`docs/guides/page-blocks.md`, also in
  Vietnamese) — declaring a block, the props schema, data at read time, what the AI sees, tests.
- `docs/security/review-2026-11.md` has a "Black-box test" section: the running server (SQLite and
  PostgreSQL, two tenants, every module) attacked from the outside — what was tried, what held, and
  the findings with their fixes.
- `docs/security/review-2026-11.md`: the report of the pre-1.0 security review (an internal review
  with AI assistance, not a third-party audit) — scope, method, findings and their fixes, and what is
  still open. `SECURITY.md` links to it.
- Linux binaries for x86_64 and aarch64 (`autoxide-X.Y.Z-<target>.tar.gz`, the same program as in the Docker image)
  attached to every GitHub release.
- Release candidates `X.0.0-rc.N` before a major release: marked as pre-releases on GitHub, and their image is tagged
  `X.0.0-rc.N` only — never `latest` or `X.Y`.
- `autoxide_testkit::record_response` records, for `cargo xtask coverage-api`, a call a test made without
  `TestRequest` (the binary's real runtime, an SSE stream, a WebSocket over a real port).

### Changed

- Every REST endpoint and MCP tool is now called successfully by at least one end-to-end test on both SQLite and
  PostgreSQL (`cargo xtask coverage-api --run` reports 100%).
- For module authors: the Rust API docs of the public contract (`autoxide-kernel`, `autoxide-testkit`, the
  `autoxide` library and each module's `api`) are now in English, so they read on docs.rs and in `cargo doc`.
  `cargo xtask check` keeps new doc comments there in English (rule `doc-language`).
- Property tests compare the safe-link and embed-address rules of page blocks and post bodies against a WHATWG URL
  parser, and check `If-None-Match` handling.
- A patch release for an older release line no longer takes the `latest` image tag or GitHub's "Latest release" mark.

### Fixed

- Module `conversations`: a burst of unread chat messages now gives one notification per window, with the window
  starting at the first unread message. Before, windows followed the wall clock, so messages sent just across a
  window boundary sent two notifications. A recipient who reads everything closes the window, and the next message
  opens a new one.
- Module `orders`: a delivered order no longer gets stuck when its invoice cannot be issued automatically (e.g. the
  shop has no document series yet): warranties, points and the other work on delivery still happen, the invoice
  stays a draft, and asking again with `POST /api/v1/orders/{id}/invoice` once the series exists issues it (it
  answered 500 before). Warranties are no longer opened twice nor block the event when a delivery event is
  delivered again.
- Module `organizations`: on a single-tenant install the root unit is created the first time another module asks for
  it, so e.g. opening the ledger book of the shop (`POST /api/v1/ledger/books`) no longer fails with "there is no
  organization unit with this id" until someone has used the organizations API.
- Module `promotions`: buyers (customer accounts, which hold no permission) can use their voucher wallet, enter claim
  codes, save vouchers and ask for flash-sale reminders; these endpoints refused them because they asked for
  `promotions.use`. A staff account still needs `promotions.use`.
- Module `promotions`: releasing the promotion usage held for an order by hand (`POST
  /api/v1/promotions/redemptions/{id}/release`) answered 500 on PostgreSQL, because the write permission was checked
  on a read-only connection.
- A SePay webhook whose `X-SePay-Timestamp` header is an extreme number (e.g. `-9223372036854775808`) is rejected as
  an invalid signature instead of failing with a 500 error.
- Property tests now try to break webhook signatures and bodies (SePay, MoMo, GHN, Standard Webhooks), form tokens
  and the private-network filter for outbound calls; a nightly workflow runs them with 20,000 cases each.
- Module `tax`: with prices that include tax, a tax chain ending in an exempt rate no longer puts the rounding
  remainder (e.g. `-1 VND`) on the exempt rate; it goes to the last taxed rate, so exempt lines always show zero tax.
- Module `tax`: a quantity too large to compute (up to 28 digits are accepted) is a `validation_failed` error instead
  of a 500, a negative quantity is rejected, and a tax-inclusive price lower than the per-unit taxes it includes is
  rejected instead of producing a negative net price.
- Module `promotions`: carts whose line totals reach the `i64` limit no longer crash the discount calculation.
- Sign-in with an OpenID Connect provider: an `id_token` whose `exp`, `iat` or `nbf` claim is an extreme number no
  longer crashes the request (500); the time checks saturate instead of overflowing.
- Property tests now try to break access tokens, API keys, the `Authorization` header, OIDC `id_token` parsing, SCIM
  filters, ALTCHA solutions, `Accept-Language` and the media `Range` header.
- Module `support`: buyers and guests can rate an automatic answer on a ticket with the id of the message they see
  (`auto_reply: true`) in `POST …/tickets/{id}/auto-replies/{reply_id}/feedback`. Before, the endpoint only accepted
  the id from the staff-only log, so buyers could not call it.

### Security

- Module `auth`: reporting "this wasn't me" after an email change now also removes linked external
  sign-ins and revokes pending sign-in links and re-confirmation tokens, so an attacker who changed
  the email cannot get back in that way.
- Module `auth`: `AUTOXIDE_AUTH_TOKEN_SECRET` and `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` refuse the
  example value from `.env.example` at startup, like `AUTOXIDE_SECRET_KEY`.
- Module `auth`: a role that requires two-step sign-in (`requires_mfa`) no longer grants its
  permissions in another tenant, through a delegation or a support access grant, to a user who has
  not turned two-step sign-in on — the same rule as in their own tenant.
- Module `auth`: an account that holds a role requiring two-step sign-in and whose only second step
  is a passkey must sign in with the passkey; password, sign-in link and external sign-in are refused
  with `403 auth.passkey_required` (before, a password alone opened a session with the role's
  permissions).
- Module `automations`: saving, editing or enabling a rule whose steps need a `money` or
  `destructive` permission now requires a recent re-confirmation (`step_up_required`), and so does
  approving such a step; a rule triggered by an event requires the permission to stream that event,
  like webhooks.
- The HTTP server closes a connection whose request headers are not complete within 30 seconds, and
  pings idle HTTP/2 connections, so slow clients cannot hold connections open forever.
- `GET /api/v1/kernel/find` rejects a `q` longer than 200 characters (`422`, field `q`, code
  `length`).
- The server logs a warning at startup when rate limiting is off, when `AUTOXIDE_HTTP_CORS_ORIGINS`
  is `*`, and when `/metrics` is served on the public port.
- Connector HTTP clients for tenant-chosen addresses ignore the system proxy, so the public-address
  filter cannot be bypassed through it.
- The printable invoice HTML (`GET /api/v1/invoices/documents/{id}/render`) carries its own sandbox
  `Content-Security-Policy`, even when `AUTOXIDE_HTTP_SECURITY_HEADERS` is off.
- The startup log names the first administrator by user ID instead of email.
- Module `ledger`: a bank credit only settles a VietQR payment when it arrived in the bank account
  that payment expects; otherwise it goes to the reconciliation queue. Two concurrent `match`
  resolutions of one queue item can no longer settle two payments with one credit.
- Module `ledger`: a payment stores the amount actually collected (`captured_minor`, new column in
  migration `m0012_add_captured_amount`), and refunds are limited to it, so a short payment accepted
  as received cannot be refunded up to the expected amount. A refund notification only completes a
  refund of a payment made through the same provider.
- Module `bookings`: one client address can ask for at most 20 guest booking codes an hour (all
  phone numbers together), besides 5 per number, so a script cannot spend a shop's SMS credit by
  asking codes for many numbers. Found in the black-box test of November 2026.
- Module `auth`: an API key can no longer create a SCIM token or add or change a sign-in provider
  (REST and MCP answer `403 auth.session_required`). Both decide whose accounts can be taken over
  or signed into by the permissions of the person, not the key, so a key limited to
  `auth.scim.manage` or `auth.oidc.manage` could reach accounts with more rights than the key.
  Sign in to do these. Found in the black-box test of November 2026.
- Kernel: customer accounts can no longer list the tenant's internal tags
  (`GET /api/v1/kernel/tags` answers `403 kernel.tags_staff_only`); staff accounts still can. Found
  in the black-box test of November 2026.
- Module `plans`: the MCP tool `change_subscription` refuses a subscription bought through an app
  store (`plans.store_billed`), like the REST endpoint.
- Modules `bookings`, `inventory` and `orders`: the personal data export
  (`GET /api/v1/auth/me/export`) now includes a user's bookings, restock alerts and orders (with the
  contact and delivery details given at checkout). Deleting an account removes the name, phone, email
  and note from the user's bookings (the booking itself stays as a deposit record) and deletes their
  restock alerts; orders are kept as accounting records.
- Module `shipping`: a carrier webhook now only updates shipments booked through the carrier
  account that received it; before, a seller who knew another seller's tracking number could change
  that shipment's status with their own account's webhook.
- Releases are signed without long-lived keys (Sigstore, through GitHub Actions OIDC): the Docker image has a cosign
  signature besides its build provenance and SBOM attestations, and every release file has a build provenance
  attestation plus a cosign-signed `SHA256SUMS`. How to check them: `docs/VERIFYING.md`.
- `SECURITY.md` describes the coordinated disclosure policy (GitHub Security Advisory, CVE, 90 days).

## [0.18.0] - 2026-11-22

### Breaking (Rust)

- `autoxide-kernel` — pub enum struct variant field added (`enum_struct_variant_field_added`)
- `autoxide-kernel` — pub method parameter count changed (`method_parameter_count_changed`)

### Added

- `cargo xtask check` checks the shape of every `/api/v1` endpoint in `docs/openapi.json`: request
  bodies refuse unknown fields, errors are `Problem`, lists are paged (`Page<T>` with `limit` and
  `cursor`); exceptions are listed with a reason in `xtask/api-shape-allow.txt`.
- Module `auth`: `POST /api/v1/auth/oidc/{slug}/start` and `POST /api/v1/auth/me/identities/{slug}/start`
  accept `bind_browser`; the returned `browser_secret` must then be sent to the callback.
- Module `auth`: `POST /api/v1/auth/phone-signups` creates a buyer account from a verified order lookup
  token (no email, no password) and signs in; later sign-ins use an SMS code or a passkey.
- Kernel: `StartContext::later` gives a module a handle to a contract that a module registered after
  it provides; `autoxide_kernel::sms::VerifiedPhoneTokens` is the neutral contract for tokens issued
  after a one-time code to a phone number.
- Module `auth`: `POST /api/v1/auth/registrations` creates your own account and answers the same
  way whether the email already has one (the owner of an existing account gets a notice).
- Kernel: block registry for pages built from blocks. Modules declare blocks with `Module::blocks()`
  (name, category, label, AI hint, props JSON Schema, plan feature) and serve their data in batches through
  `BlockData`; `GET /api/v1/kernel/blocks` lists the blocks the tenant can use, with their schema.
- Module `orders`: carts return `tender_limits`, the most each plugged-in way to pay can cover before
  checkout; with `customers`, the most loyalty points the buyer can use (`kind: points`).
- Page blocks for selling: `catalog.product_grid`, `catalog.product_card`, `catalog.collection`,
  `promotions.flash_sale`, `promotions.voucher_claim`, `orders.add_to_cart`, `orders.buy_now`, `orders.cart_link` and
  `orders.reviews`. Data blocks carry the same public data as the public endpoints (current prices, units left,
  ratings), read once per block type for the whole page.
- `content`: base blocks for block-layout pages — columns, spacer, divider, text, button, FAQ, image, gallery,
  video, hero, announcement bar, countdown, email sign-up popup (always with consent and the privacy policy link),
  embedded record, search box and banner placement (`content.placement`, its scheduled banners in `blocks_data`).
- `compliance`: the legal footer block `compliance.legal_footer` (owner information and the ministry logo).
  `GET /api/v1/content/public/resolve` returns it as `legal_footer` below every block-layout page; a page cannot
  place or remove it.
- `content`: edit locks for pages and posts — `POST /api/v1/content/entries/{id}/edit-lock` takes or renews a
  2-minute lock, `GET` shows who is editing and until when, `DELETE` releases it. Someone else's live lock gives
  `409 content.edit_locked`. The lock is advisory: saving still needs a matching `If-Match`.
- `content`: page templates — `POST /api/v1/content/page-templates/presets` installs ready-made layouts for retail,
  food and drink, services, events and recruiting (English and Vietnamese); `POST /page-templates` saves a page as
  a template; `POST /entries/from-template` starts a draft page from one, leaving out blocks of modules the tenant
  does not have (`dropped_blocks`).
- `content`: shared sections — blocks placed on many pages with `content.shared_section` and edited in one place
  (`/api/v1/content/shared-sections`). Public pages show the section's current blocks without being published
  again; deleting a section still in use answers `409 content.shared_section_in_use`.
- `content`: website themes — `GET` / `PUT /api/v1/content/themes/{org_id}` set colors, fonts, spacing, radius and
  logo as flat tokens per organization unit; a store inherits its chain's tokens and overrides only what it sets.
  `effective` gives every token the website uses; colors below WCAG AA contrast come back as `warnings`. New
  permission `content.themes.manage`.
- `content`: scheduled theme variants — override part of a website's theme for a holiday, a season or an hour
  (`/api/v1/content/theme-variants`, schedules `once` / `daily` / `weekly` in the website's time zone, priority,
  draft → active → paused, copy to next year), nine ready-made presets (`GET /theme-presets`: Tết, Valentine, 8/3,
  30/4, Mid-Autumn, 20/10, Black Friday, Christmas, golden hour) and `GET /site/{org_id}/preview?at=` to see the
  website's look at any moment. New setting `AUTOXIDE_CONTENT_THEME_VARIANTS_MAX`.
- Module `invoices`: when an e-invoice is accepted, the invoice number given by the provider is stored on the document
  as `provider_number`, next to the tax authority's code (providers that assign numbers after sending).
- New experimental module `esms`: sends one-time codes and customer-care SMS through eSMS (Vietnam) under each
  tenant's own account (`esms.connection.sms.api_key`, `.secret_key`, `.brandname`, `.environment`), with a connection
  test. Advertising messages are refused. Off by default; turn on with `AUTOXIDE_MODULES=official,esms`. Written
  from the provider's public documentation; not yet verified against the live service. Guide:
  `docs/guides/providers/esms.md`.
- `cargo xtask new-module --external` now also writes a `README.md` + `README.vi.md`, an `AGENTS.md`
  with the rules for AI agents (`CLAUDE.md` links to it) and a CI workflow that runs `check.sh` on
  SQLite and PostgreSQL; `--core-path <checkout>` depends on a local checkout of Autoxide instead of
  the release tag. The gate now builds and tests a generated workspace.
- Modules can live in a repository of their own, without forking Autoxide: the `autoxide` crate is
  now also a library with one entry point, `autoxide::Autoxide::new().module(your_crate::module).run()`,
  which runs the standard command line and server with the official modules plus yours. Added modules
  get migrations, permissions, events, jobs, OpenAPI routes, MCP tools, translations and settings like
  built-in ones. Guide: `docs/guides/writing-a-module.md`; working example (its own Cargo workspace,
  tested on SQLite and PostgreSQL by CI): `examples/external-module`.
- `cargo xtask check-module <dir>` runs the module rules of `cargo xtask check` on a crate outside
  the repository.
- The module contract now states what is stable for modules kept elsewhere (`autoxide-kernel`,
  `autoxide-testkit`, `autoxide::Autoxide`, the `api` of official modules) and how it may change
  before and after 1.0 (`docs/MODULE_GUIDE.md`, "Stability of the module contract").
- Module `catalog`: feature `testing` adds `autoxide_catalog::api::testing::FakeCatalog`, an in-memory
  catalog (variants, price history, reference prices, floors, bundles, display prices, the sale-price
  hook) for the tests of modules that sell, stock or discount products.
- `autoxide-testkit`: `FakeMailer`, an in-memory `Mailer` with the real `dedupe_key` rule. Module
  `address`: feature `testing` adds `autoxide_address::api::testing::FakeAdministrativeUnits`, a small
  in-memory list of provinces and communes for the tests of modules that check addresses.
- Module `media`: feature `testing` adds `autoxide_media::api::testing::FakeMedia`, an in-memory media
  library (visibility, size, alt per language, uploader, image for AI) for the tests of modules that
  attach media.
- New experimental module `ghn`: connector for the carrier Giao Hang Nhanh (GHN) behind `shipping` — connection test,
  quotes, bookings, labels, cancellation, tracking and status webhooks, with each tenant's own GHN account (token and
  shop id on the carrier account). Written from GHN's public documentation; not yet verified against the live
  service. Turn it on with `AUTOXIDE_MODULES=official,ghn`. Guide: `docs/guides/providers/ghn.md`.
- `shipping`: the `webhook_path` of a new carrier account now names the tenant
  (`/api/v1/shipping/webhooks/{carrier_code}/{hook}/{token}`), so a carrier needs no tenant header or tenant domain.
  Addresses given out before keep working.
- Documentation: the README quickstart explains where the first administrator's password file is
  (`/var/lib/autoxide/data/initial-admin-password` in the data volume) and how to remove it, lists the
  modules the image contains, shows `If-Match` with `curl`, and notes curl 7.82 for `--json`, the
  build time from source and building behind a company proxy. `docs/DEPLOY.md` adds a minimal
  Kubernetes example (`deploy/kubernetes/autoxide.yaml`), encrypted off-site backups and
  point-in-time recovery on PostgreSQL.
- Kernel: `rows::lock_key` serialises write transactions on a name (a Postgres transaction-level
  advisory lock; nothing extra on SQLite, whose write transactions already run one at a time).
- Module `content`: `GET /api/v1/content/public/resolve` and preview links return a page's block layout with
  `blocks_data`, the data of its data blocks read once per block type; a failing block is `null` and the page still
  answers. The `ETag` covers the block data.
- `AUTOXIDE_HTTP_METRICS_ADDRESS`: serve `/metrics` (which has no authentication) on its own port
  that only the metrics collector reaches; `/metrics` then leaves the API port. Metrics stay off by
  default.
- Blocks for block-layout pages from four modules: `forms.embed` (a form by key, its public definition in
  `blocks_data`), `menus.menu` (a website menu by key, resolved like `GET /api/v1/menus/public/{key}`),
  `newsletter.signup` (sign-up box, consent text and privacy link required) and `comments.thread`.
- `autoxide modules` lists every module of the program — official ones and those a binary of your
  own added — with its tier, whether it is on, what it depends on and, for modules that are off,
  the tables that still hold data. `--json` prints the same for programs and agents.
- For module authors: `autoxide_kernel::migration::helper_tables` creates a new module's event and
  job tables with one call; `autoxide_kernel::time::SignedDuration` (no need to depend on `jiff`);
  `cargo xtask new-module --external <dir> <module> <entity>` generates a workspace of your own
  (a module and its server) from `examples/external-module`.
- OpenAPI: every operation of an experimental module carries `"x-stability": "experimental"` and
  says so in its description; `docs/mcp-tools.json` has `stability` for every tool, and MCP tool
  descriptions of experimental modules say they may change.
- Moving a tenant to another database, and splitting or merging tenants, answer
  `409 tenant_move_modules_off` while the tenant has data of a module that is turned off, instead
  of leaving that data behind. The startup warning and `autoxide doctor` now also look at the
  database of every placement for such data.
- `AUTOXIDE_MODULES` chooses which modules run: `core`, `official` (the default), `all`, module
  names to add and `-name` to leave one out; modules that an enabled module needs are turned on
  with it. A module that is off serves no routes, MCP tools, jobs or events, is absent from the
  OpenAPI document served by the server and from `/llms.txt`, and its migrations do not run; data
  it already has is kept. `docs/openapi.json`, `docs/mcp-tools.json` and the SDKs still describe
  every module. See `docs/MODULES.md`.
- Modules have a tier: core (cannot be turned off: `auth`, `mail`, `idempotency`), official, and
  experimental (`bookings`, `newsletter`, `comments`, `support`, `conversations`, `analytics`,
  `reporting`, `automations`), whose API may still change between releases.
  `GET /api/v1/kernel/modules` returns `stability` for each module, and `autoxide doctor` lists
  the modules that run and those that are off.
- Module authors: `Module::stability`, `Module::essential` and `Module::depends_on` (all with
  defaults).
- New experimental module `momo`: the MoMo payment gateway (Vietnam) behind `PaymentGateway`, with one MoMo business
  account per tenant (`momo.connection.account.partner_code`, `.access_key`, `.secret_key`, optional `.environment`
  and `.return_url`). Payment links and QR codes, payment notifications (IPN) at each tenant's own address, status
  checks, full and partial refunds, and "test connection" from the settings API. New settings `AUTOXIDE_MOMO_API_URL`
  and `AUTOXIDE_MOMO_SANDBOX_API_URL`; new error codes `momo.account_rejected`, `momo.amount_out_of_range`,
  `momo.currency_not_supported`, `momo.notification_not_final`, `momo.order_already_created`,
  `momo.refund_already_sent` and `momo.return_url_required`. Written from the provider's public documentation; not yet
  verified against the live service. Turn it on with `AUTOXIDE_MODULES=official,momo`. Guide:
  `docs/guides/providers/momo.md`.
- Module `content`: pages can have a block layout body (`{"type": "layout", …}`) instead of rich text, checked
  against the block registry (deny by default, values per screen size, visibility per screen size, one layout per
  translation). `PUT /api/v1/content/entries/{id}/layout` replaces it and `PATCH` changes part of it with JSON Patch
  (RFC 6902), both with `If-Match`; drafts, revisions, previews and schedules work as for rich text. First base
  blocks: `content.section`, `content.heading`.
- Partner connections per tenant (provider adapters): each tenant's own webhook address at
  `GET /api/v1/kernel/connections/webhooks`, received at `POST /api/v1/ledger/webhooks/{provider}/{hook}` and
  `POST /api/v1/ledger/bank-feeds/{provider}/{hook}`; new MCP tools `kernel.set_setting` (not for secrets),
  `kernel.delete_setting`, `kernel.test_connection`, `kernel.list_connection_webhooks`; new error codes
  `provider.not_configured` and `provider.webhook_unknown`. Guide: `docs/guides/provider-adapters.md`.
- Module `sepay` (experimental; written from the provider's public documentation, not yet verified against the live
  service): confirms VietQR bank transfers from SePay's bank transaction notifications. Each tenant connects its own
  SePay account (`sepay.connection.bank.*` settings); signed webhooks (HMAC-SHA256 or API key) at
  `POST /api/v1/ledger/bank-feeds/sepay/{hook}` and the SePay transaction API for missed notifications. New setting
  `AUTOXIDE_SEPAY_API_URL`. Guide: `docs/guides/sepay.md`.
- Module `einvoice_sepay` (experimental; written from the provider's public documentation, not yet verified against
  the live service): sends issued invoices to the tax authority through SePay eInvoice (e-invoice provider `sepay`).
  Each tenant connects its own account (`einvoice_sepay.connection.api.*` settings). VAT and sales invoices in VND,
  replacements and adjustments, status until the tax authority answers, PDF / XML download. New settings
  `AUTOXIDE_EINVOICE_SEPAY_API_URL` and `AUTOXIDE_EINVOICE_SEPAY_SANDBOX_API_URL` (per-tenant `environment`). Guide: `docs/guides/sepay-einvoice.md`.
- Module `ledger`: feature `testing` adds `autoxide_ledger::api::testing::FakeLedger` and `FakeLedgerModule`, an
  in-memory ledger for the tests of modules that post entries, take payments or listen to
  `ledger.payment_succeeded`, so module authors no longer copy a fake ledger into their tests.
- Modules `notifications` and `compliance`: feature `testing` adds
  `autoxide_notifications::api::testing::FakeNotifier` and
  `autoxide_compliance::api::testing::FakeConsentLedger`, in-memory fakes for the tests of modules
  that send notifications or check consents.
- Guide "Opening a shop" (`docs/guides/shop.md`, Vietnamese `shop.vi.md`): from the quickstart to a first
  order paid with MoMo, delivered by GHN, with SMS through eSMS and an e-invoice through SePay eInvoice;
  the same flow runs as an end-to-end test on SQLite and PostgreSQL.
- Module `ledger`: the tenant setting `ledger.payments.default_provider` picks the payment partner when
  a payment does not name one and the server has several.

### Changed

- New setting `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT` (default `data/initial-admin-password`): where `autoxide serve`
  writes the generated password of the first administrator.
- **Request bodies refuse unknown fields everywhere.** Most endpoints already answered a field they do
  not know (often a misspelt one) with `422 invalid_body`; the remaining ones — sign-in, sessions,
  password and email changes, users and roles in `auth`, tags, notes, views, texts, approvals, bulk
  actions and exports in the kernel, address validation, a few `catalog`, `forms` and `promotions`
  bodies — now do the same instead of ignoring it, and their schemas say `additionalProperties:
  false`. The MCP tools `auth.create_api_key` and `auth.create_role`, which share those bodies, refuse unknown fields too. A client that sent extra fields to these endpoints must stop sending them. SCIM 2.0,
  partner callbacks, the cart line (`PUT /api/v1/orders/carts/{id}/lines/{variant_id}`) and bodies
  built from several parts are unchanged.
- The example module in its own repository (`examples/external-module`, and so `cargo xtask new-module
  --external`) now pins the same Rust toolchain as the core (1.100.0).
- Guide "Writing a module in your own repository": explains `helper_tables` for the event and job
  tables of a new module.
- `AUTOXIDE_STARTUP_TASKS`: a task of a module that is turned off is skipped with a warning
  instead of stopping the server; an unknown task of a module that is on is still an error.
- **Upgrade action:** experimental modules (`bookings`, `newsletter`, `comments`, `support`,
  `conversations`, `analytics`, `reporting`, `automations`) no longer run unless
  `AUTOXIDE_MODULES` names them. If you use any of them, add for example
  `AUTOXIDE_MODULES=official,newsletter,comments` (or `AUTOXIDE_MODULES=all` for the behavior of
  0.17) before restarting. Nothing is deleted: when the database holds rows of a module that is
  off, `autoxide serve` logs a warning and `autoxide doctor` reports `modules_turned_off`, both
  with the exact line to add; `autoxide copy` and `autoxide backup create` / `restore` refuse to
  run until those modules are on. See "Upgrading from 0.17 or earlier" in `docs/MODULES.md`.
- Setting or removing a tenant setting of the `connection` group (a partner account) now needs a recent sign-in:
  `PUT` / `DELETE /api/v1/kernel/settings/{name}` answer `401 step_up_required` otherwise (API keys are not asked).
  For adapter authors: `ProviderAccounts::webhook_url`, `provider::Environment` (sandbox accounts per tenant) and
  `Principal::require_fresh`.
- Build: the pinned Rust toolchain (`rust-toolchain.toml` and the Docker build image) is now 1.100.0.
- Module `shipping`: carrier quotes carry the recipient and the parcel's size when the cart has them;
  GHN quotes no longer send placeholder recipient values once the buyer entered a name and phone.
- Module `notifications`: a message whose provider account the tenant has not set up yet
  (`provider.not_configured`) is skipped with the reason `channel_disabled` instead of failing.

### Deprecated

- Module `auth`: `POST /api/v1/auth/register` (sunset 2027-05-21); use
  `POST /api/v1/auth/registrations`.

### Fixed

- Module `catalog`: similar-product lists no longer lose entries when two index jobs for the same
  product, or the very first products of a tenant, are indexed at the same time.
- Module `catalog`: similar-product lists stay complete when several embedding index jobs run at the
  same time; a later job no longer deletes the entries an earlier job had just written.
- Module `organizations`: `%` and `_` in the `q` filter of `GET /units` and `GET /groups` are matched
  literally instead of acting as wildcards.
- Modules `plans` and `bookings`: a `ledger.payment_succeeded` event whose amount is less than what is
  due (a short payment accepted during reconciliation) no longer marks a billing period paid or
  confirms a booking; a short booking deposit is refunded instead.
- Module `orders`: first-order promotions now apply to buyers with no earlier order (by account or
  phone number) instead of never applying.

### Security

- Module `auth`: signing out, ending a session, changing or resetting the password and disabling an
  account now stop the access tokens of the ended sessions at once (`401 auth.session_ended`), instead
  of letting them work until they expire (15 minutes by default). Checked in the same database query
  as before, so requests make no extra round trip.
- Module `auth`: granting roles (memberships, invitations, SCIM group mappings, OIDC default roles)
  now compares the scope of each permission, not only its name; an invitation is checked again
  against the inviter's current permissions when it is accepted.
- Module `auth`: SCIM only links, deactivates or changes the email of accounts whose permissions the
  token's creator also has; an email changed through SCIM on a linked pre-existing account is no
  longer marked as verified.
- Module `auth`: recovering an account by password reset also removes its outside sign-in links,
  and every password change revokes pending sign-in links and confirmation tokens.
- Module `auth`: a sign-in provider links an existing account by email only when whoever last
  configured the provider has all of that account's permissions (new column
  `auth_oidc_provider.configured_by`).
- Module `auth`: failed sign-ins are counted per email and client address, with a wider limit for
  the email as a whole, so one client can no longer lock someone else's account. Wrong current
  passwords and second-factor codes are counted per account.
- Module `auth`: customers confirm their current password against their own account kind.
- Module `auth`: using a sign-in link on an account whose email was never verified verifies it and
  removes any password, session, passkey, API key, authenticator app and outside sign-in set up
  before.
- Module `auth`: a passkey's signature counter is updated with a compare-and-swap.
- Module `auth`: a multi-organization Microsoft Entra provider that allows sign-up must list
  `allowed_email_domains`.
- The release image is built from base images pinned by digest, and every GitHub Action in CI and release workflows is
  pinned to a full commit SHA; Dependabot proposes updates weekly.
- Module `customers`: a gift card attached to an account can only be spent or attached by that
  account; a referral reward is taken back when the qualifying order is refunded below the
  minimum order amount.
- Module `ledger`: two bank transfers for the same VietQR payment matched at the same time never
  lose the extra transfer; it always opens a `duplicate_payment` item.
- Module `orders`: a cash-on-delivery collection for a shipment with no matching delivery is
  counted once, even when the event arrives again.
- Module `promotions`: `%` and `_` in the `q` search of promotions match themselves.
- Module `promotions`: `POST /promotions/evaluate` and the MCP tool `promotions.evaluate_cart`
  need `promotions.read` covering the unit of the cart (`org_out_of_scope` otherwise).
- Modules `customers` and `orders`: every lookup by id is filtered by tenant.
- MCP tools (and automation steps) ask for a recent sign-in confirmation for sensitive permissions, as REST does.
- `webhooks`: subscribing an endpoint to an event needs the event's `stream_permission` (`*`: all of them), as the
  event stream does.
- Tenant templates cannot use `{% autoescape %}` (`template.autoescape_forbidden`).
- `media`: uploaded SVG files may only contain known SVG elements; `<!DOCTYPE`, entities, CDATA and processing
  instructions are refused. New setting `AUTOXIDE_MEDIA_IMAGE_JOBS` (default 2) limits how many images are decoded at
  once.
- The API reference page loads a pinned Scalar script with Subresource Integrity; the quickstart turns the page off by
  default.
- `AUTOXIDE_SECRET_KEY` set to the example value is refused; `compose.yml` requires it. A warning is logged when
  `AUTOXIDE_HTTP_CLIENT_IP_HEADER` is set without `AUTOXIDE_HTTP_TRUSTED_PROXIES`.
- Searches and slug checks escape `%` and `_` in user text.
- `automations`: a rule created, edited or enabled with an API key runs with at most that key's permissions and unit
  fence, and pauses (`credential_revoked`) when the key is revoked.
- The generated password of the first administrator is written to `data/initial-admin-password` (mode 0600), not to
  the log.
- Kernel: exporting the data of another tenant (`/api/v1/kernel/tenants/{id}/exports…`, MCP `export_tenant`) and
  making a sandbox of it now need access to that tenant (header `Autoxide-Tenant` under a support access grant in
  force); requests, downloads and download links of an export are recorded in the tenant's own events
  (`kernel.tenant_export_requested`, `kernel.tenant_export_accessed`). New codes
  `kernel.export_needs_tenant_access`, `tenancy.sandbox_needs_tenant_access`.
- Module `ledger`: resolving a reconciliation item with `match` now requires the amount collected
  to equal the amount due and the payment to be the one the item is about and still waiting for
  its money; a different amount needs the new action `accept_received`. The event
  `ledger.payment_succeeded` carries the amount actually collected.
- Module `compliance`: a phone number that entered too many wrong sign-in codes within 24 hours
  (`AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY`, default 10, counted across all its codes) gets no
  new code and no code check until the oldest wrong entry is 24 hours old (`compliance.otp_daily_limit`).
- Modules `orders` and `promotions`: per-buyer promotion limits now count every buyer, signed in or
  not, by account, phone number and delivery address; a promotion with a per-buyer limit is refused
  when the buyer cannot be identified (`promotions.buyer_unidentified`).
- Module `promotions`: the MCP tool `promotions.list_vouchers_of_user` only returns vouchers of
  promotions in units the caller can read.
- Request logs and traces record the matched route template (`http.route`, e.g. `/api/v1/notes/{id}`) instead of the
  raw path; the span field `path` is removed.
- Module `bookings`: the staff check on a booking reads the resource within the booking's tenant;
  module `customers`: resetting a profile's total spent is also filtered by tenant.
- `mail`: a tenant's own SMTP server (`mail.connection.smtp.url`) must be an `smtp://` or `smtps://` address on the
  public Internet; it is checked when saved and again when connecting. New setting
  `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS` (default `false`) allows private networks. Connection errors shown to the
  tenant are general.

## [0.17.0] - 2026-11-21

### Added

- `compose.quickstart.yml`: run Autoxide in one command (SQLite in a volume, migrations applied, a
  first administrator, reference data loaded, API reference on), shown first in the README.
- The MCP guide walks from the quickstart to a working assistant in Claude Desktop or Cursor: a
  least-privilege API key, the client configuration, and real requests (stock, draft invoices,
  reports).
- The Docker image carries OCI labels (description, source, documentation, licenses).
- `autoxide serve` can prepare itself on start, all off by default: `AUTOXIDE_MIGRATE_ON_START=true`
  applies pending migrations, `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` (with
  `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` or `…_PASSWORD_FILE`, else a generated password logged once)
  creates the first administrator while there is none, and `AUTOXIDE_STARTUP_TASKS` runs maintenance
  tasks such as `address.import,tax.import_pack,promotions.load_legal_data`. Servers starting
  together take turns through a migration lock (a Postgres advisory lock, a lock file next to the
  SQLite file), which `autoxide migrate up` takes too.
- `GET /` answers with the server's name, version and links to the OpenAPI document, the API
  reference (when on), the MCP endpoint, `/llms.txt` and `/health/ready`.
- Module `catalog`: draft a product from 1 to 8 photos of the media library with AI
  (`POST /products/from-images`, runs in the background). The result is always a draft product
  marked `ai_assisted`, with texts, a category of your own tree and the attribute values the model
  was sure of; prices, stock and the SKU are left for you.
- Module `media`: other modules can get an image prepared for AI (`Media::ai_image`: a thumbnail
  without metadata, never the original).
- Module `catalog`: digital products are delivered as download links. Attach a file uploaded through
  `files` to a digital variant (`POST /variants/{id}/digital-assets`); a paid order gives each line a
  download right with a limit and an expiry, revoked when the order is cancelled or refunded. Buyers
  spend a download with `POST /public/downloads/{token}` (or `POST /downloads/{id}` when signed in)
  and get a short-lived signed file address that accepts `Range`. Staff list, revoke and reissue the
  rights of an order. New settings `AUTOXIDE_CATALOG_DOWNLOAD_LINK_SECONDS`,
  `AUTOXIDE_CATALOG_DEFAULT_DOWNLOAD_LIMIT`, `AUTOXIDE_CATALOG_DEFAULT_GRANT_DAYS`.
- Module `files`: other modules can read an uploaded file through the new `Files` trait, with the
  same viewing rules as `/api/v1/files`.
- Module `auth`: SCIM `Groups` (filters, PATCH of `members` as Entra ID and Okta send it) and mapping
  rules from a group to a role at an organization unit (`/api/v1/auth/scim/group-mappings`,
  `GET /api/v1/auth/scim/groups`). Joining or leaving a group grants or removes the role at once;
  roles given by hand are never removed by SCIM. Groups without a rule appear in the work inbox
  (`auth.scim_unmapped_groups`).
- Module `auth`: SCIM 2.0 endpoint at `/api/v1/auth/scim/v2` (`Users`, `ServiceProviderConfig`,
  `ResourceTypes`, `Schemas`; filters `eq`/`ne`/`co`/`sw`/`ew`/`pr`, PATCH per RFC 7644) so Microsoft
  Entra ID, Okta and Google Workspace can create, change and disable staff accounts. `active: false`
  disables the account and revokes its sessions, refresh tokens and API keys in the same transaction.
  Tenant SCIM tokens are managed at `/api/v1/auth/scim/tokens` (permission `auth.scim.manage`, plan
  feature `auth.scim`). Guide: `docs/guides/scim.md`.
- Kernel: `autoxide_kernel::http::StandardErrorBody` keeps an error body that follows another
  standard (e.g. SCIM errors) instead of turning it into Problem Details.

### Changed

- Module `media`: the AVIF encoder is now an opt-in build feature (`cargo build --release
  --features avif`), because it depends on an unmaintained build-time library. The default build
  and the Docker image have no AVIF encoder; with `AUTOXIDE_MEDIA_AVIF=true` such a build refuses
  to start and explains how to build with AVIF. AVIF copies already stored are still served.
- MCP endpoint (`/mcp`, `/mcp/<module>`): served by Autoxide's own implementation of the MCP
  specification instead of the `rmcp` library. It speaks protocol version `2026-07-28` (no
  handshake, `server/discover`, per-request `_meta`, `Mcp-Method` / `Mcp-Name` headers) and every
  earlier version that starts with `initialize`. Tools, resources, prompts and permissions behave
  as before.
- Module `files`: S3 storage now uses the small `rusty-s3` signing library over the existing HTTP
  client, and local disk storage is built in, instead of `object_store` (which pulled in an
  unmaintained crate). Settings, stored files and behaviour are unchanged, including the server's
  IAM role on AWS when no access key is set.
- Kernel: new time types `autoxide_kernel::time::{Timestamp, Date}` built on `jiff` 1.0, replacing
  the unmaintained `chrono` step by step. Stored values, JSON and OpenAPI stay exactly as before;
  modules keep working while they move over.

### Removed

- Mobile SDKs (Swift, Kotlin, Dart) removed; the TypeScript SDK stays. For a native or Flutter app, generate a client
  from `docs/openapi.json` with your platform's OpenAPI generator, or call the REST API directly.

### Fixed

- Module `compliance`: a late result of an old identity check no longer verifies a profile again
  after it was revoked, approved by hand, or moved on to a newer check; that attempt is kept as
  `superseded`.
- Module `compliance`: two profiles with the same identity document verified at the same time no
  longer both become `verified`; the later one waits for a reviewer (`duplicate_document`). New
  migration `m0020_kyc_verified_document`.
- Module `compliance`: when two cases that hid the same target are closed at the same time, the
  target is shown again (`compliance.target_restored`) instead of staying hidden.
- Kernel: starting placement migration runs at the same time can no longer queue two runs that
  migrate in parallel; the others get `kernel.migration_run_busy` (409). New kernel migration
  `m0039_migration_run_active_key`.
- Module `bookings`: several people who are the first to book the same class at the same time all
  get a seat while the class has room, instead of `bookings.slot_taken`.
- Module `conversations`: an automatic reply is no longer added to a conversation that was just
  closed or handed to a person; marking as read from two devices at once never moves the read
  cursor back.
- Module `automations`: runs started at the same time can no longer go over
  `AUTOXIDE_AUTOMATIONS_MAX_RUNS_PER_HOUR`.
- Module `content`: banners created at the same time can no longer go over the placement's
  `max_items` or share a position.
- Module `newsletter`: confirming and unsubscribing at the same time always ends unsubscribed.
- Module `tax`: two changes of a tax profile with the same `If-Match` no longer both pass; the
  later one gets `412`.
- Module `orders`: two checkouts of the same cart with different `Idempotency-Key`s no longer
  create two orders; the later one gets `orders.cart_closed` (409) and its holds are released.
- Module `orders`: closing a POS shift waits for sales being written and counts them in the expected
  cash; a sale can no longer be recorded in a shift that was just closed (`orders.shift_not_open`).
- Module `plans`: voiding a billing period while its invoice is being issued now also cancels that
  invoice; a voided period never keeps a live VAT invoice.
- Module `plans`: the daily usage reconciliation no longer overwrites limit holds and releases made
  while it counts, so a tenant cannot go over a limit because of it; holds that have expired but
  are not yet released stay counted until the release job returns them.
- Module `promotions`: approving and rejecting a seller's application at the same time no longer
  leaves flash-sale slots for a rejected application; a seller cannot edit an application while it
  is being reviewed.
- Module `promotions`: two promotions activated at the same time can no longer both pass the legal
  limit on discount days per year; a promotion changed while it was being checked is refused with
  `promotions.changed_while_activating` (409) instead of being turned on unchecked.
- MCP endpoint: protocol errors answered with HTTP 400 or 404 now carry the JSON-RPC error body the
  MCP specification requires, instead of a Problem Details body, so clients that support several
  protocol versions recognize the server as a `2026-07-28` server.
- Tenant data export (`/api/v1/kernel/tenants/{id}/exports`) writes date columns as `YYYY-MM-DD`; they were
  exported as `null`, so the dates were missing from the file.
- Module `auth`: removing two sign-in links of an account at the same time can no longer remove
  both and lock the owner out; the "last way to sign in" check now runs inside the transaction,
  after locking the account row.

### Security

- The unmaintained `chrono` and `chrono-tz` crates (RUSTSEC-2026-0543, RUSTSEC-2026-0555) are no longer
  dependencies: every time value uses `jiff` through `autoxide_kernel::time`. Stored values, JSON and the
  OpenAPI document are unchanged.
- The bundled SQLite is now built from `libsqlite3-sys` 0.40 (through `sqlx` 0.9.1), which fixes
  RUSTSEC-2026-0459; the exception for it is gone from `deny.toml`.

## [0.16.0] - 2026-11-20

### Added

- Module `customers`: wishlist (merged from the browser at sign-in), recently viewed products,
  abandoned cart reminders sent only to buyers who consented to marketing (stopped when they order or
  withdraw consent), and referrals rewarded once after the referred buyer's first completed order.
- Module `customers`: loyalty points in lots with their own expiry (earned when an order completes,
  oldest lot used first, never below zero under concurrent use), membership tiers by 12-month
  spending with an earning multiplier, manual adjustments with a reference, birthday / purchase /
  points-exchange vouchers through promotions, and the unused points kept as a liability in the
  ledger at their value when earned.
- Module `orders`: checkout accepts `tenders` (e.g. `{"kind": "points", "input": {"points": 500}}`)
  to pay part or all of an order; the payment partner collects only the rest, and an order paid in
  full by tenders is confirmed at once.
- Buyers can sign in or create an account with a phone number and a code sent by SMS (`POST /api/v1/auth/phone/codes`, `POST /api/v1/auth/phone/login`); such accounts have no email (`email` is `""`) and confirm sensitive changes with `"method": "phone_code"` on `POST /api/v1/auth/me/reauth`. `compliance` sends and checks the codes. See `docs/guides/authentication.md`.
- Module `customers` (step 47): sales profiles of buyers keyed by account or phone number (keyed hash
  per shop), registration at the counter, purchase history and totals built from order events,
  masked phone and email for staff with an audited `GET /customers/{id}/contact`, manual and
  rule-based customer groups (total spent, orders, recency, tier, tags, units) plugged into carts of
  `orders` for price lists and promotions, MCP tools. Guide: `docs/CUSTOMERS.md`.
- Gift cards and store credit in `customers`, **off by default** (`AUTOXIDE_CUSTOMERS_STORED_VALUE_ENABLED` plus the plan features `customers.gift_cards` / `customers.store_credit`): issue, look up (wrong codes throttled) and void gift cards, staff store credit adjustments, `/me` views, and checkout tenders `gift_card` / `store_credit`. Value is spent only in the issuing shop; there is no cash-out path. See `docs/CUSTOMERS.md`.
- Wishlist alerts in `customers` (`GET`/`PUT /api/v1/customers/me/wishlist/alerts`): buyers turn on back-in-stock and real price-drop alerts with their own consent; alerts are batched hourly within the allowed hours, at most one message a day by default and once every 7 days per product. New `Catalog::display_prices` reads the public price of products and variants. See `docs/CUSTOMERS.md`.

### Changed

- CLI: `autoxide backup` / `restore` print the absolute path of the backup, explain a permission
  error with the fix (create the directory, give it to uid 10001), and `backup` warns when run in a
  container with a target that is not on a volume or mount. `serve` and `user create` on a database
  that is not migrated now say how many migrations are pending (first few names) and which command
  to run, with the stable error code `kernel.migrations_pending`, instead of listing every
  migration.
- The release binary is about half the size (377 MB → 198 MB; the Docker image shrinks by the same
  amount) and slightly faster: release builds strip symbols and use thin link-time optimization
  with one codegen unit. Panic messages still name the file and line; backtraces no longer name
  functions.
- Module `orders`: checkout and point-of-sale orders write all order lines and their taxes with
  one statement per table instead of one per line, so placing a large order holds the write lock
  for less time. Responses do not change.
- Faster public shop reads, same responses: the product list and its facets look up seller
  names once per page instead of once per seller (new `OrgDirectory::units`; its default
  implementation keeps older implementations working); the product page no longer reads image
  `alt` overrides and option counts twice; the deprecated `GET /content/public/menus/{key}` reads
  all linked terms in one statement.
- Module `orders`: order events carry `buyer_key` (keyed hash of the buyer's phone, never the
  number), `placed_at` and `goods_paid` (paid for goods after discounts, with tax, without shipping).
- Docs: README and the deployment guide now start with a released Docker image and SQLite
  (migrate, first administrator, reference data, serve, backup and restore with a mounted
  directory), list the `promotions.load_legal_data` step, and use the real repository URL.

### Fixed

- Module `auth`: an invitation revoked while it is being accepted either stays revoked (the
  acceptance fails) or is accepted (the revoke answers `409`) — never both; revoke no longer
  emits an event for an invitation that was accepted in the meantime.
- Module `automations`: enabling a rule checks that it is still the version the enabler validated
  (`412` otherwise) — an agent edit in between can no longer be enabled under a human's
  permissions without review. Concurrent edits get distinct version numbers.
- Module `bookings`: changes to one booking are serialised — two reschedules at once no longer
  leak a slot or release the old session seat twice, and a deposit that arrives while the hold
  expires no longer confirms a booking whose slot was already released (Postgres).
- Module `catalog`: writes to a product (status, variants, documents) lock the product row, so a
  product cannot go on sale while a required document is being removed, and two concurrent variant
  edits no longer both emit `catalog.preorder_date_changed` (Postgres).
- Module `comments`: hiding a comment target while the owning module changes its close date no
  longer loses the hide (Postgres); `If-Match` on a target is checked on the locked row.
- Module `compliance`: two KYC callbacks for the same attempt processed at once record the result
  and emit `compliance.kyc_verified` once. Adding tracking tags at the same time bumps the cookie
  policy version for every new provider (visitors are asked again), and creating the banner twice
  at once no longer fails with `500` (Postgres).
- Module `invoices`: a replacement or adjustment issues only while the original is still
  correctable; a second draft replacing the same invoice (issued at the same time or later) is
  refused with `invoices.not_correctable` instead of booking the revenue twice.
- Module `ledger`: postings lock their accounts before checking status and floor, so raising a
  floor or closing an account at the same time can no longer let a posting through below the new
  floor or into the closed account (Postgres). Account updates no longer overwrite a concurrent
  change.
- Module `notifications`: registering the same push endpoint or device token twice at the same
  time keeps a working subscription — the stored secret is always sealed for the row's own ID.
- Module `promotions`: pausing and ending (or two activations of) the same promotion at the same
  time no longer both succeed from the old status — the loser gets `409` instead of a `200` that
  recorded a version and an event (and released the plan slot) for a transition that did not
  happen (Postgres). Edits and deletes read the status under the same lock.
- Module `shipping`: two COD statements that list the same shipment (different references, or
  one statement repeating a line) settle it once — the carrier COD was credited twice on Postgres
  (and for a repeated line on SQLite too). Two people resolving the same COD discrepancy at once:
  the second gets `409` instead of overwriting the first resolution.
- Module `support`: a message sent while the ticket is being closed no longer reopens the closed
  ticket on Postgres; concurrent status changes no longer both start from the old status; an
  automatic reply re-checks inside its transaction that the ticket is still open and that no other
  automatic reply got in first.

### Security

- Module `bookings`: parallel guesses of a guest phone code all count towards the five-attempt
  limit on Postgres.
- Module `orders`: guesses of a guest order-lookup code are counted before the code is checked,
  so a burst of parallel guesses cannot check more than five codes.
- Module `support`: parallel guesses of a guest ticket's verification code all count towards the
  five-attempt limit on Postgres (they used to see the same attempt count, so the limit did not
  stop a burst of guesses).

## [0.15.0] - 2026-11-20

### Added

- `auth`: `POST /api/v1/auth/api-keys/{id}/rotate` (and MCP tool `auth.rotate_api_key`) replaces an API key with a new
  one of the same name, permissions, unit, allowed addresses and kind; the old key keeps working for `overlap_hours`
  (0 to 72, 24 by default) so programs can switch. Keys show `rotated_from`.
- Module `inventory`: pre-orders — variants sold as `preorder` with a `preorder_limit` never take more places than the
  limit, even when many buyers order at once (`inventory.preorder_sold_out`); cancelling gives the place back; arriving
  stock is allocated to pre-order lines in the order they were placed (event `inventory.preorder_allocated`).
- Module `inventory`: purchasing — suppliers with their payable from `ledger`, purchase orders received in parts, goods
  receipts (`PN-…`) posted to the ledger once by a job with a retryable `ledger_status`, supplier returns reversing the
  posting; MCP tool `inventory.create_receipt`.
- `auth`: API keys take `allowed_ips` (addresses or CIDR ranges, at most 50); a request from elsewhere gets 403
  `network_not_allowed`. Every key now expires: omitting `expires_at` gives the longest lifetime,
  `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (365 days by default), and a later date is refused (`too_far`). **Upgrade note:**
  existing keys without an expiry date get one 365 days after the upgrade.
- `auth`: roles take `denies`, permissions the role forbids. A denied permission wins over every grant of the user's
  other roles, even the built-in `admin` role; `permission_denied` answers `reason: denied_by_role` (or `missing`).
- Kernel: `Principal::check` decides one record (`Decision::Allow` / `Missing` / `OutOfScope`) from the same rule
  that builds the list filter (`scope_condition`); a randomized test proves both agree on SQLite and Postgres.
- Module `inventory`: lots with expiry dates (first expired, first out; `GET /lots?expiry_state=`; unit setting
  `inventory.expiring_days`; daily job `inventory.expire_lots` writing expired lots off) and serial numbers that are
  sold only once; transfers keep lots and serial numbers.
- Module `orders` (step 45, first part): carts for signed-in buyers and guests (`Cart-Token`, returned once, only
  its hash kept), one active cart per buyer and shop, guest carts merged on sign-in (`POST /carts/{id}/merge`);
  prices, discounts, shipping fees and taxes always computed again by the server from `catalog`, `promotions`,
  `shipping` and `tax` (`quote_token` for checkout, `free_shipping_remaining`); coupon codes and wallet vouchers kept
  apart, rejected codes listed with the reason; abandoned carts (`orders.cart_abandoned`, `GET /carts?status=abandoned`)
  and expired carts purged; the contract `autoxide_orders::api` for steps 46–49 with the extension point
  `OrderExtensions`.
- Benchmark dataset (step 39): `scripts/bench-seed.sh small|full` fills a fresh benchmark database with
  made-up data of real size (full: 5,000 users, 50,000 images with their smaller copies, 100,000 posts in two
  languages with categories, tags and authors, 1,000,000 comments in reply threads) through the tasks
  `auth.bench_seed`, `media.bench_seed`, `content.bench_seed`, `comments.bench_seed`. The tasks exist only in a
  binary built with the cargo feature `bench-seed` (release builds do not have it) and refuse to run without
  `confirm=yes-this-is-a-benchmark-database` or on a customer that already has data. `scripts/loadtest.sh` takes
  `LOADTEST_DATASET=small|full` to measure the public read paths of a website on that data.
- `catalog` (step 41): automatic sale prices on the public product lists through the plug-in point
  `autoxide_catalog::api::CatalogExtensions::set_sale_price_source`; `catalog` listens to
  `promotions.automatic_prices_changed` and rebuilds the storefront of those variants.
- Module `inventory`: stock transfers between warehouses (draft, in transit with `incoming`, partial receipt carrying
  the source's average cost, close, cancel; numbers `CK-…`) and stock counts (`KK-…`, counting while selling, CSV
  import, differences applied as `count` ledger lines with a reason); MCP tools `inventory.create_transfer`,
  `inventory.receive_transfer`.
- `catalog` (step 41): public reads for websites under `/api/v1/catalog/public` — product cards with filters by
  category, attribute, price range, text (with or without accents), seller and rating, product pages by slug,
  the category tree and a sitemap, each with an `ETag` and `Cache-Control: public, no-cache`; stores hide chain
  products with `PUT /api/v1/catalog/stores/{org_id}/overrides/{product_id}`; prices are kept ready by the job
  `catalog.refresh_storefront`, the per-minute schedule `catalog.apply_scheduled_prices` (event
  `catalog.price_effective`) and the task `catalog.rebuild_storefront`.
- Module `promotions` (step 43, first part): promotions as rules reaching buyers automatically, by coupon (shared
  code or batch of codes) or as one-time vouchers in a buyer's wallet; kinds percent / amount off, fixed price, buy X
  get Y (cheapest free, same item, specified rewards), free shipping, flash sale, tiers, bundle price, add-on deals,
  gift choice; conditions (customer groups, channels, payment method, carrier, province, tier, client, first order,
  time windows in the store's time zone); stacking in three classes (`product`, `order`, `shipping`) with
  `exclusivity`, `combines_with`, `stop_after`, `priority` or `best_for_buyer`; who pays each discount, shared to the
  cent; hold → confirm → release of every counter (uses, per-buyer keys, day, budget, flash units, gifts, codes,
  vouchers) in one transaction; legal limits (50% of the price before the promotion, discount days per year) and notice
  rules as dated data loaded with `autoxide task promotions.load_legal_data`, checked before turning on;
  `autoxide_promotions::api::Promotions` for `orders`; MCP tools `promotions.*`.
- Module `inventory` listens to `orders.order_confirmed`, `orders.order_cancelled` and `orders.return_received`
  (optional subscriptions) and confirms, releases or restocks once even when an event arrives again.
- Module `inventory` (step 42): stock reservations for orders through `autoxide_inventory::api::Inventory`
  (`reserve` / `confirm` / `fulfil` / `release` / `restock`, `availability`, `in_stock_at`) that never oversell under
  concurrent requests; bundles take stock from components; warehouse choice per store (`PUT /sources/{store}`,
  `PUT /settings/{store}`: nearby first, split); the minute job `inventory.expire_reservations`;
  `GET /reservations`, `POST /reservations/{id}/release`, MCP tool `inventory.release_reservation`.
- `catalog` (step 41, D-222): derived price lists written as real price rows by a job, price rounding rules
  (`/api/v1/catalog/rounding-rules`), bulk price changes with preview, approval (optionally by a second person) and
  temporary prices (`/api/v1/catalog/price-lists/{id}/changes`).
- `GET /api/v1/kernel/ops/backlog` and MCP tool `kernel.ops_backlog` (permission `kernel.ops.read`, platform staff
  only): job and event backlogs by module, the dead-letter queue, database connections and the newest backup of every
  database (step 39).
- Restore drill (step 39): an end-to-end test backs up data made over the API, restores it into an empty database
  (across PostgreSQL and SQLite when the gate runs on PostgreSQL) and checks the server starts, the old administrator
  signs in and the data and files match; `docs/DEPLOY.md` has "Restoring, step by step".
- Module `inventory` (step 42, first part; `docs/INVENTORY.md`): stock per variant and warehouse (`on_hand`,
  `available`), an append-only movement ledger, adjustments with a reason from the tenant's list
  `inventory.adjustment`, weighted average cost per warehouse (`inventory.cost_changed`), reorder points with
  `inventory.low_stock` / `inventory.out_of_stock`, the task `inventory.verify_levels` and a `doctor` check; MCP
  tools `inventory.*`.
- `shipping`: cash on delivery recorded as obligations in the ledger (never held), carrier statements imported
  from CSV or the carrier's API and matched by tracking number, discrepancies (amount, unknown, overdue) resolved
  with a reason code; `shipping.cod_settled` carries `seller_org_id`.
- `shipping`: carrier accounts (encrypted credentials, connection test), carrier quotes with a timeout, shipments
  from `orders.fulfillment_requested` or by hand (parcels, partial delivery, booking between two transactions,
  cancel, labels), one status table for every carrier, signed carrier webhooks stored as received and applied by
  a job, events `shipping.shipment_*` for orders.
- `shipping`: shipping rates set by each shop (zones by province, weight tiers with volumetric weight, free
  shipping from an order value, store pickup, methods inherited down the organization tree) and `POST /quote`,
  the same computation as `ShippingRates::quote` / `confirm_option` for orders.
- New module `shipping` (step 44, first part; `docs/SHIPPING.md`): buyer address books (Vietnamese addresses checked
  against the administrative units of `address`, generic foreign addresses, exactly one default, export and erasure
  with the account) and the contract for `orders` and carrier connectors in `autoxide_shipping::api`
  (`ShippingRates`, `AddressBook`, `CarrierRegistry`, `ShippingCarrier`, an in-memory `FakeCarrier`).
- `catalog` (step 41): typed attributes, required category attributes with effective dates, prohibited and
  conditional goods as shared rules with their legal basis (`autoxide task catalog.load_restrictions`, Vietnam pack),
  product documents, product `readiness` with filter and counts (`GET /api/v1/catalog/products/counts`), tax category
  checked against the tax engine on going on sale, and the public `path` of each product translation.
- `auth`: `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` — while changing `AUTOXIDE_AUTH_TOKEN_SECRET`, access tokens signed with
  an old key are still accepted, so nobody is signed out (step 39). `docs/DEPLOY.md` has the steps.
- New module `analytics` (step 57): cookieless website analytics kept in your own database. Pages send events to
  `POST /api/v1/analytics/public/events` (up to 20, unknown or malformed ones dropped, bots and foreign pages
  dropped, `AUTOXIDE_ANALYTICS_EVENTS_PER_MINUTE` per network block); anonymous sessions use a random key per day
  that is deleted once the day is over, and neither addresses nor user agents are stored. Modules declare event
  types (`Module::analytics_events`, from the browser or taken from their own events) and funnels
  (`Module::funnels`). An hourly job adds events up per day; reports read only those totals: `/overview`, `/pages`,
  `/sources`, `/campaigns`, `/objects`, `/types`, `/funnels/{key}`, per website (organization unit) with
  `analytics.read`. Events are linked to a signed-in user only with consent `analytics.personal`; withdrawing
  unlinks them. MCP tools `analytics.overview`, `analytics.top_pages`, `analytics.top_objects`, `analytics.funnel`
  (read only); summary metric `analytics.visitors`; settings `AUTOXIDE_ANALYTICS_*`. Guide: `docs/ANALYTICS.md`.
- Module `catalog` (step 41, first part; `docs/CATALOG.md`): products with variants, options, SKU and barcode
  unique per tenant, sale modes (in stock, backorder, pre-order), bundles, images from `media`; a category tree;
  price lists per store, chain and customer group with append-only price history, scheduled and temporary prices,
  price floors; `autoxide_catalog::api::Catalog` for inventory, promotions, shipping and orders; MCP tools
  `catalog.*`.
- New module `support` (step 53): customer support tickets. Customers open tickets from the website (signed in, or
  as guests with an email or phone number confirmed by a one-time code; guests keep a ticket token), staff open
  tickets for customers, other modules through `SupportIntake`. Messages are only added (hidden with a reason, never
  edited); internal notes notify mentioned colleagues; signed-in customers attach media they uploaded. One state
  machine (`open`, `pending_agent`, `pending_customer`, `solved`, `closed`). `POST /me/claim` attaches verified guest
  tickets to the account. `media::api::Media::uploaders` tells who uploaded items.
- `support`: support teams of an organization unit (`/teams`, members who take tickets), routing rules by category and
  channel (`/routing-rules`, inherited down the tree) and round-robin assignment to members who can answer the ticket.
- `support`: support policies per organization unit (`/policies/{org_id}`, inherited down the tree: categories,
  response-time targets per priority in business minutes, business hours, days off, auto-close days, guest tickets).
  Deadlines count business time and stop while waiting for the customer; jobs `support.sla_check` (marks late tickets,
  event `support.ticket_breached`) and `support.auto_close`; work source `support.tickets`; `GET /reports/summary`.
- `support`: link tickets to records of any module (`/tickets/{id}/links`, checked in the record registry), saved
  replies with variables (`/macros`, `/tickets/{id}/macros/{macro_id}/render`), hand-over as a consumer complaint or to the
  platform (`/tickets/{id}/escalate`; never two complaint cases), customer ratings (`…/satisfaction`).
- `compliance`: new trait `ComplaintIntake` opens a consumer complaint from another module's record (one case per record).
- `support::api`: attach point `SupportFacts` where later modules (`shipping`, `orders`) attach a `FactSource` that
  answers simple questions from exact data (used by automatic answers, D-230).
- `support`: MCP tools (`support.list_tickets`, `get_ticket`, `reply_ticket`, `add_internal_note`, `update_ticket`,
  `link_ticket`, `suggest_reply`) with the REST permissions; AI reply drafts (`/tickets/{id}/reply-suggestions`, never
  sent by themselves); email replies into tickets through the trait `InboundMail` (off by default); guide
  `docs/SUPPORT.md` (EN + VI).
- `support`: automatic answers to simple questions (off by default, per unit): the AI only classifies; Rust rules send
  either an approved saved reply word for word (`PUT /macros/{id}/auto-reply`, with a review day) or a sentence built
  from exact data by a `FactSource`; never for complaints, refunds, cancellations, payment problems, personal data,
  legal questions, angry customers or blocked words. "Talk to a person" (`…/handoff`), feedback that retires wrong
  answers, `POST /auto-reply/preview`, `GET /auto-replies`, MCP tool `support.preview_auto_reply`; `AutoResponder` for
  chat (step 61). Setting `AUTOXIDE_SUPPORT_AUTO_REPLY_FLAG_LIMIT`.
- New module `automations` (step 58): "when … then …" rules without code. Triggers: an event of any module, a
  schedule (hourly, daily, weekly in the rule's time zone), a manual call, or a figure leaving its usual range
  (`fact:<kind>` / `summary:<id>` against a threshold or the average of the same weekday over 4 weeks). Conditions
  are a fixed tree of operators; actions are existing MCP tools (arguments filled from the trigger with templates)
  plus `wait`, `stop_if` and `notify`. Rules run in jobs with the current permissions of their owner, once per
  trigger, with an `Idempotency-Key` per step; risky steps wait for a person's approval; rules made by AI agents wait
  until a person enables them; loops and too many runs pause the rule. REST under `/api/v1/automations` (rules,
  runs, dry runs, catalog, templates), MCP tools `automations.list_rules`, `get_rule`, `test_rule`, `create_rule`,
  `update_rule`; permissions `automations.read`, `automations.manage`, `automations.run`; settings
  `AUTOXIDE_AUTOMATIONS_RUN_RETENTION_DAYS`, `AUTOXIDE_AUTOMATIONS_MAX_RUNS_PER_HOUR`,
  `AUTOXIDE_AUTOMATIONS_TICK_SECONDS`. Guide: `docs/guides/automations.md`.
- Kernel: `automation::AutomationDirectory` (every module's MCP tools, called with the same checks as `/mcp`),
  `Module::automation_templates`, `AccessPath::Automation` (changes made by a rule's run carry it in the audit log),
  `StartContext::summary_metrics()`.
- Scheduled backups (step 39): every `AUTOXIDE_BACKUP_INTERVAL_HOURS` (default 24, `0` off) a background process backs up
  each database into the file storage under `kernel/backups/<database>/<id>/`, keeping the newest
  `AUTOXIDE_BACKUP_KEEP` (default 7); files are copied too only with `AUTOXIDE_BACKUP_INCLUDE_FILES=true`. Runs are
  recorded in `kernel_backups`; `autoxide doctor` warns (`kernel.backup_age`) when backups are off or too old;
  metrics `backup_*` and alerts `AutoxideBackupTooOld`, `AutoxideBackupFailed`. `docs/DEPLOY.md`: "Scheduled backups".
- Module `bookings` (step 60): bookable services (duration, buffers, capacity, deposit), staff, rooms and
  equipment with weekly schedules in the unit's time zone, time off and extra hours, and public free times
  (`GET /api/v1/bookings/public/availability`, cached 15 seconds). Guide: `docs/BOOKINGS.md`.
- Bookings that never overlap (step 60): customers book at `POST /api/v1/bookings/public/bookings`, the shop at
  `POST /api/v1/bookings/bookings`; a unique key on 5-minute cells stops double booking on SQLite and PostgreSQL, a
  conditional update keeps classes within capacity (`bookings.slot_taken`, `bookings.capacity_full`). Deposits hold
  the booking while the customer pays through `ledger`; unpaid holds are released. Confirm, check in, complete,
  no-show, cancel and reschedule follow the unit's policy, with refunds through the payment partner. New permission
  `bookings.read`.
- Booking reminders through `notifications` 24 hours and 2 hours before the start, never sent twice; guests book
  and cancel with a one-time SMS code (`POST /api/v1/bookings/public/phone-codes`); customers list their bookings at
  `GET /api/v1/bookings/me/bookings`; `.ics` calendar files; MCP tools `bookings.availability`,
  `bookings.list_bookings`, `bookings.create_booking`, `bookings.reschedule_booking`, `bookings.cancel_booking`.
- Kernel helpers for the commerce modules (step 41): `Subscription::optional` (listen to an event of a module
  that may not be installed, without a startup error), `autoxide_kernel::csv::{write, read}` (an RFC 4180 reader
  with row numbers in errors, shared by every import) and `autoxide_kernel::slug` (one slug rule for `content` and
  `catalog`).
- Jobs: `JobRegistration::timeout` lets a job kind run longer than 4.5 minutes; the worker extends its claim while
  the job runs and stops the job if it loses the claim.
- `autoxide_kernel::backup` (`write_backup`, `BackupSink`, `DirectorySink`, `StorageSink`): the core of `autoxide
  backup`, shared with the scheduled backups of step 39. A backup never copies files under `kernel/backups/` (the
  scheduled backups themselves).
- `deploy/prometheus/autoxide-alerts.yml` (alerting rules, each with an `action` saying what to do) and
  `deploy/grafana/autoxide-dashboard.json`; `docs/DEPLOY.md` gains "Monitoring" and a "Runbook" (server errors, slow
  requests, stuck queue, dead-letter queue, connections, full database, leaked keys, lost last administrator,
  updating while two versions run). `cargo xtask check` keeps the metric names in those files in line with the code.
- Queue backlog gauges at `/metrics` (step 39): `jobs_pending`, `jobs_oldest_pending_seconds`, `jobs_dead`,
  `events_pending`, `events_oldest_pending_seconds`, `events_dead` (by `database` and `module`) and
  `database_connections` / `database_connections_max` (by `pool`), updated every `AUTOXIDE_METRICS_BACKLOG_SECONDS` by
  processes that run background work; past `AUTOXIDE_METRICS_MAX_DATABASE_LABELS` databases the rest are added up
  under `database="other"`.
- New module `reporting` (step 38): reports across a customer tree. Modules declare the figures their events
  produce (`Module::facts`; first ones: `invoices.issued_total`, `invoices.issued_count`, `ledger.revenue`,
  `ledger.tax_output`); facts of every tenant — also tenants on other databases — reach a store at the root tenant
  within `AUTOXIDE_REPORTING_FORWARD_SECONDS`. `GET /api/v1/reporting/kinds`, `/summary` (per day, week, month,
  tenant or unit; per currency, with an optional converted total and `missing_rates`), `/facts`, `/lag`,
  `POST /rebuild`; MCP tools `reporting.kinds`, `reporting.summary`, `reporting.facts`. Permissions
  `reporting.read` (scoped) and `reporting.manage`. `ledger.entry_posted` / `ledger.entry_reversed` carry `lines`.
- Kernel: `tenancy::distribution` lets a module send records from a parent tenant to its child tenants (also on
  other databases) through a job that can run again without making copies.
- Split a branch of a tenant into a tenant of its own on another database, and merge tenants back, keeping every id
  and the history (step 38): `autoxide tenant split|merge|relocation-status` (`--dry-run`, `--resume`), and for
  platform staff `POST /api/v1/kernel/relocations` (dry run by default, runs as a job) and
  `GET /api/v1/kernel/relocations/{id}` (permission `kernel.tenants.relocate`). Tenants send a request with
  `POST /api/v1/kernel/tenant/relocation-requests` (permission `kernel.relocations.request`); it lands in the work
  inbox of the platform staff. Modules declare how their tables move (`Module::relocation`); the plan lists rows,
  references across the boundary and unique conflicts before anything changes. The audit log of what moves is
  written again into the target's hash chain; the report store follows (`reporting.rehome`). New setting
  `AUTOXIDE_RELOCATION_DRAIN_SECONDS`; new tenant status `merged`; events `kernel.relocation_started`,
  `kernel.relocation_finished`, `kernel.relocation_failed`.
- Unit groups for reports (step 38): free sets of units of a tenant, from any branch (e.g. "stores in the north"),
  under `/api/v1/organizations/groups` (`member_count` and `excluded_org_count` only count units within your scope)
  and MCP tools `organizations.list_groups`, `organizations.create_group`, `organizations.add_group_members`,
  `organizations.remove_group_member`; permission `organizations.groups.manage` (whole tenant only); events
  `organizations.group_*`. A group grants no access: `GET /api/v1/reporting/summary` and `/facts` take `group_ids`
  and `group_by=group`, always cut down to the caller's scope, and report `excluded_org_count`.
- Sandboxes, first part (step 38): `POST /api/v1/kernel/tenants/{id}/sandboxes` makes a test copy of a tenant on the
  same database (no personal data), ready when its job is done; staff of the tenant enter it with
  `Autoxide-Tenant: <sandbox id>` through an automatic delegation. `GET …/sandboxes`, `POST /sandboxes/{id}/extend`,
  `DELETE /sandboxes/{id}`; MCP tools `kernel.list_sandboxes`, `kernel.create_sandbox`, `kernel.extend_sandbox`;
  permissions `kernel.sandboxes.read`, `kernel.sandboxes.manage`; plan limit `kernel.sandboxes` (1 when the plan does
  not say). Every response of a sandbox carries `Autoxide-Sandbox: true` and `X-Robots-Tag: noindex, nofollow`;
  `GET /api/v1/kernel/tenant` adds `kind`, `sandbox_of`, `sandbox_expires_at`. Sandboxes are deleted after
  `AUTOXIDE_TENANCY_SANDBOX_DAYS` (default 30) unless extended. Setting `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`.
- `autoxide doctor` warns when `AUTOXIDE_AUTH_TOKEN_SECRET` is not set (check `auth.token_secret`), as the
  deployment guide already said; the README's installation steps now include importing the reference data
  (`autoxide task address.import`, `autoxide task tax.import_pack`).
- `ledger`: `POST /api/v1/ledger/bank-accounts/{id}/vietqr-preview` makes a sample VietQR code to scan before taking
  real payments (nothing is stored); `GET /api/v1/ledger/books/{id}/integrity` checks a book's hash chain on demand.
- `invoices`: `POST /api/v1/invoices/documents/{id}/refresh` asks the e-invoice provider about a document now;
  `GET /api/v1/invoices/vat-summary?from=&to=` adds up output VAT by kind of document and VAT rate.
- `compliance`: `GET /api/v1/compliance/overview` counts the work waiting in each area (identity checks, websites,
  incidents, cases, data subject requests), filled per permission. Identity profiles carry `subject_name`,
  `missing_documents` and the reviewer's `review_note` (reject and revoke take `note`).
- `GET /api/v1/kernel/records/types` lists the record types (with `has_children`); `organizations` registers
  `organizations.unit` so other modules can show a unit's name.
- Every list endpoint takes `count=true` and answers `pagination.total`, the number of items matching the filters, on
  the first page (one extra query, only when asked). MCP list tools take `count` too.
- `ledger`: `PATCH /api/v1/ledger/bank-accounts/{id}` (account name, bank feed, `active` / `disabled`); accounting
  periods carry `entries` and `sealed_entries`; `GET /api/v1/ledger/payments` filters by `amount`, `currency` and
  `org_id`.
- `invoices`: `POST /api/v1/invoices/exports/{id}/retry` makes a failed accounting export again
  (`invoices.export_not_retryable` for one already `ready`).
- `compliance`: `GET /api/v1/compliance/purposes` counts the people who consented and who withdrew per purpose;
  `GET /api/v1/compliance/rules` takes `as_of` (the version of each rule in effect then), `jurisdiction` and `key`.
- `GET /api/v1/kernel/devtools/requests` (and the `request_log` tool) filter by `status_class` (`2xx` … `5xx`).
- Step 40, signing in with Google, Microsoft, GitHub or any OpenID Connect provider (off by default,
  `AUTOXIDE_AUTH_OIDC`): each tenant adds its providers with `POST /api/v1/auth/oidc-providers` (permissions
  `auth.oidc.manage`, `auth.oidc.read`; `GET/PATCH/DELETE /api/v1/auth/oidc-providers/{id}`; client secrets stored
  encrypted and never returned). `GET /api/v1/auth/oidc/providers` lists the buttons; `POST
  /api/v1/auth/oidc/{slug}/start` answers the provider's address (PKCE S256, one-time `state`, `nonce`) and `POST
  /api/v1/auth/oidc/{slug}/callback` answers like `POST /api/v1/auth/login` (two-step sign-in still applies). ID tokens
  are checked against the issuer's JWKS (`RS256`, `ES256` only); GitHub reads the primary verified email. An existing
  account is linked only when both sides have verified the email (Microsoft: only with `xms_edov`); otherwise `409
  auth.oidc_link_required`. New accounts only with `allow_signup` and open registration or a default role. People link
  and unlink providers at `/api/v1/auth/me/identities…` (never the last way to sign in). Providers on private
  networks are refused unless `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS=true`. Linked identities are in the personal
  data export and deleted with the account. MCP tools `auth.list_oidc_providers`, `auth.create_oidc_provider`,
  `auth.update_oidc_provider`, `auth.delete_oidc_provider`, `auth.list_my_identities`. Guide: `docs/guides/oidc.md`.
  For module authors: the SSRF filter moved from `webhooks` to `autoxide_kernel::net`.
- Step 40, a replaceable search engine for module authors: `context.search_documents(SearchKind, source)` declares a
  searchable kind (weighted fields, equality filters, read permission); `SearchIndex::enqueue` in the transaction of a
  change queues the job `kernel.search_sync`, which indexes current documents and drops deleted ones (safe to repeat);
  `SearchIndex::search` limits results to the tenant and the caller's units inside the engine. The default engine
  keeps the index in the tenant's database (`kernel_search_docs`, exact accents ranked before folded matches); another
  engine is a module calling `context.search_backend(name, …)`, chosen by `AUTOXIDE_SEARCH_BACKEND`.
  `autoxide task kernel.reindex [kind=…] [tenant=…]` rebuilds the index. Module search boxes and
  `GET /api/v1/kernel/find` are unchanged.
- Step 40, uploads straight to storage: when files are on S3, `POST /api/v1/files/uploads {name, content_type, size,
  sha256}` answers a signed `PUT` link (type and SHA-256 signed, 15 minutes by default) and
  `POST /api/v1/files/uploads/{id}/complete` reads the object back, checks its size and SHA-256 (a mismatching file is
  removed, `422 files.upload_mismatch`) and creates the file with the upload's id; calling it again returns the same
  file. The media library gets the same pair (`/api/v1/media/uploads`, plus `folder_id`, `tags`, `org_id`), checking the
  content like an upload through the server (real type, SVG, image size). On disk storage the answer is `409
  …direct_upload_unavailable`. Concurrent completions create one record; uploads never completed are removed by the
  hourly jobs `files.purge_expired_uploads` / `media.purge_expired_uploads`; plain files reserve the storage quota from
  the start. MCP tools `files.create_upload`, `files.confirm_upload`, `media.create_upload`, `media.confirm_upload`.
  Settings `AUTOXIDE_FILES_DIRECT_MAX_BYTES`, `AUTOXIDE_FILES_DIRECT_UPLOAD_SECONDS`, `AUTOXIDE_MEDIA_DIRECT_MAX_BYTES`,
  `AUTOXIDE_MEDIA_DIRECT_UPLOAD_SECONDS`. Guide: `docs/guides/direct-uploads.md`; bucket CORS in `docs/DEPLOY.md`. For
  module authors: `Storage::{presign_upload, head}` (defaults: no link, `head` through `get`), `autoxide_kernel::upload`
  (`DirectUploads`, `uploads_migration`, `inspect`, `UploadLink`).
- Step 40, real-time events: `GET /api/v1/kernel/events/stream?names=…` streams, as Server-Sent Events, the events modules
  declare streamable — `content.entry_published` (`content.read`), `comments.comment_created` (`comments.moderate`),
  `media.item_uploaded` (`media.read`) — to signed-in callers with that permission, in their tenant only (a permission
  narrower than the tenant receives only the caller's own events). Never raw table changes. Resume with `Last-Event-ID`
  (or `last_event_id`) without losing events kept in the last 7 days (`event: reset` beyond), at-least-once; correct on
  several servers (each reads the outbox tables, one shared query per database for every stream); limits per user,
  tenant and server (`429 kernel.stream_too_many`); streams close after 30 minutes and on shutdown. Off by default:
  `AUTOXIDE_EVENTS_STREAM`, `…_POLL_MS`, `…_MAX_CONNECTIONS`, `…_MAX_PER_TENANT`, `…_MAX_PER_USER`. The module catalog
  gives each event's `stream_permission`. Guide: `docs/guides/realtime-events.md`. For module authors:
  `EventInfo::streamable(permission)`.
- Step 51: a tracked background job someone asked for (list export, bulk action…) emits `kernel.job_finished` when it
  finishes or fails for good; `notifications` turns it into an in-app message for that person, and turns
  `kernel.record_note_added` into an in-app message for each person mentioned in a note.
- Step 51 P11: `POST /api/v1/me/can` takes `feature` and `limit` per question and answers `feature_not_in_plan` and
  `quota_exceeded` (with the real usage), each with `upgrade_to`: the plans on sale that would allow it
  (`Entitlements::plans_offering`, answered by `plans`).
- Step 51: `GET /api/v1/kernel/records/{kind}/{id}/usages` lists the records using a record — posts using an image or
  embedding a record, menus linking to it — from modules whose `<module>.read` you hold (`ReferenceSource`). Media items
  are now a record type (`media.item`) of the resource directory.
- Step 40, rate limits on several servers: `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` shares the limit per API key between
  every server through the database (`kernel_throttle`, key per tenant and API key), taking requests in lots of
  max(1, burst / 4), so a key gets at most one lot per server more than its limit each minute. `memory` stays the
  default: measured, `database` costs 1–11% requests per second with one busy key (`docs/BENCHMARKS.md`). `autoxide
  doctor` warns about `database` with SQLite. For module authors: `Throttle::take` takes up to n hits in one statement.
- Step 40, MCP: the endpoint `/mcp` also serves **resources** (`resources/list`, `resources/read`) and **prompts**
  (`prompts/list`, `prompts/get`), filtered by permission like tools; one the caller may not use answers like one that
  does not exist. Resources: `autoxide://kernel/llms.txt`, `autoxide://kernel/openapi.json`, `autoxide://kernel/modules`
  (`kernel.modules.read`), `autoxide://content/guide` and `autoxide://content/schema/entry` (`content.read`),
  `autoxide://comments/guide` (`comments.moderate`). Prompts: `content.draft_post` (writes a draft, never publishes) and
  `comments.moderate_queue`. `GET /llms.txt` (public, llmstxt.org format) tells agents where the OpenAPI document and
  `/mcp` are, how to authenticate, the conventions and the installed modules; it is generated from the code at start.
  The module catalog gains `description`, `resources` and `prompts`; `docs/mcp-tools.json` lists resources and prompts.
  For module authors: `Module::{mcp_resources, prompts, description}` (empty by default), `McpResource`
  (`text`, `schema::<T>`, `new`), `Prompt`, `PromptArgument`, `PromptArguments::fenced`.
- Step 51 P19: list exports take `cf.<key>` columns for the tenant's active custom fields (by default every one is
  exported); custom fields of visibility `public` on posts and pages are copied into the published version and returned
  by the public reads (`custom_fields`); the plan limit `kernel.custom_fields` counts active fields (deleting one gives its
  slot back); MCP tool `kernel.list_custom_fields`.
- Step 51 P20: `POST /api/v1/kernel/tags/{id}/apply {kind, add, remove}` tags or untags up to 500 records at once, one
  `kernel.record_tags_changed` event per changed record; records already in the wanted state are `skipped`.
- Step 51 P12: pending approval requests show in the work inbox of the people who may decide them (source
  `kernel.approvals`); MCP tools `kernel.list_approvals` and `kernel.decide_approval` (a person decides, an agent cannot).
  `WorkSource::for_any_signed_in` lets a source filter its own items instead of requiring one permission.
- Step 52, AI in the admin: `POST /api/v1/kernel/filters/parse {resource, text}` turns a sentence into the query parameters of
  a list, each checked against the list's filter schema (invalid ones come back in `ignored`); nothing is run. Needs the `ai`
  module.
- Step 52, safe undo: `POST /api/v1/content/entries/{id}/unarchive` brings an archived post or page back as a draft
  (event `content.entry_unarchived`).
- Step 52, developer tools: `GET /api/v1/webhooks/deliveries` lists the deliveries of every endpoint (filter `status`,
  `endpoint_id`); `POST /api/v1/webhooks/deliveries/{id}/redeliver` sends a finished delivery again with the same body and
  `webhook-id` (event `webhooks.delivery_redelivered`); MCP tools `webhooks.list_deliveries` and `webhooks.redeliver`.
  `GET /api/v1/kernel/devtools/events?object=<kind>:<id>` lists the events of a record from the audit log
  (`kernel.devtools.read`).
- Step 52, developer tools: a per-tenant log of signed-in REST calls and MCP tool calls (`mcp:<tool>`), with the route template,
  status, error `code`, duration, `Idempotency-Key`, approval id, request id and trace id — never bodies, tokens, query strings
  or tool arguments. `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` (`kernel.devtools.read`) filter
  it by `actor_kind`, `api_key_id`, `path`, `status` and time. Written in the background; kept `AUTOXIDE_REQUEST_LOG_DAYS`
  days (14 by default, `0` turns it off).
- Step 52, phone admin: navigation items carry a `mobile` hint (`NavItem::mobile`, bottom bar / "More" / hidden);
  `GET /api/v1/kernel/navigation?device=mobile` (and the MCP tool with `device`) returns at most 5 bottom-bar items,
  leaves out items hidden on phones and orders by placement. `device=desktop` (the default) is unchanged.
- Step 52, pins: `/api/v1/me/pins` lets each user pin up to 20 screens or records per tenant, reorder them
  (`PUT /api/v1/me/pins/order`) and unpin; pins are in the personal-data export and removed with the account.
- Custom fields (step 51): modules let tenants add their own fields to a record type
  (`Module::custom_field_targets`); `/api/v1/kernel/custom-fields` defines them (`kernel.custom_fields.manage`;
  14 types, labels and help by language, required, options, ranges, default, visibility, filterable). Values live
  on the record (`custom_fields`), checked by `CustomFields::validate` with every problem at once; filterable
  fields are indexed in the same transaction and lists filter on `cf.<key>=<eq|in|gte|lte|prefix>:<value>`.
  Posts and pages take custom fields.
- Retention catalog: `audit` (`audit.entries`), `webhooks` (`webhooks.deliveries`, 30 days) and `newsletter`
  (`newsletter.subscribers`, `newsletter.unconfirmed`) now declare how long they keep personal data, so
  `GET /api/v1/compliance/retention` and the processing register cover every module.

- Step 37, mobile push (`docs/NOTIFICATIONS.md`): `GET /api/v1/notifications/me/device-tokens` lists your registered
  devices (tokens are stored encrypted and never returned) and the MCP tool `notifications.list_my_devices`; a device token
  the provider rejects is removed at once, one that fails 10 times in a row too, and one failing device no longer blocks the
  others. Firebase Cloud Messaging / Apple Push Notification service connectors still need the provider's keys. Step 37 is
  complete. Decision D-368.
- Step 37, the newsletter on the shared consent ledger of `compliance` (`docs/NEWSLETTER.md`): every confirmed subscription
  is a consent (`marketing`, scope `newsletter.list:<id>`, channel `email`) and unsubscribing withdraws it; withdrawing in
  `compliance` unsubscribes; each batch asks the ledger again and skips people without consent (`consent_withdrawn`, no
  sending when the ledger cannot answer); existing confirmed subscriptions are recorded by the new hourly job
  `newsletter.backfill_consents`. Campaigns take `format: "template"` to personalise the subject and bodies for each recipient
  (`subscriber.name`, masked `subscriber.email`, `list.name`, `unsubscribe_url`), checked on save. Decision D-367.
- Step 37, notification templates written by the tenant (`docs/NOTIFICATIONS.md`): drafts checked against the variables
  of the kind on save (syntax, unknown and required variables, every problem at once), publish into immutable versions (the
  last 20 kept), rollback and unpublish, preview with sample data, test send to the caller only (verified email or own
  inbox, 10 per hour), under `/api/v1/notifications/templates/{kind}/{channel}/{locale}/` (`draft`, `publish`, `versions`,
  `rollback`, `published`, `preview`, `test-send`), `GET /kinds/{kind}/schema`, and mail branding `GET|PUT /branding`. Every
  email now has an HTML part in a branded MJML layout (new library `mrml`) next to the plain-text part; the footer adds the
  owner's legal name and address from the legal profile. Kinds may declare `variables` and `sample`. A published template
  that fails with real data falls back to the default text (`error_code = template_fallback`). Permissions
  `notifications.templates.read`, `notifications.branding.manage`; MCP tools `notifications.get_template_schema`,
  `notifications.preview_template`, `notifications.update_template_draft`; events `notifications.template_published`,
  `…template_rolled_back`, `…template_unpublished`, `…branding_updated`. The kernel template check no longer reports built-in
  functions (`range`, `dict`…) as unknown variables. Decision D-366.
- Tenant wording (step 51): modules mark the texts a tenant may replace (`Module::overridable_texts`; content: the
  terms "Post" and "Page"); `GET /api/v1/kernel/texts`, `PUT/DELETE /api/v1/kernel/texts/{locale}/{key}`
  (`kernel.texts.manage`) set the tenant's wording — plain text, the same placeholders as the default, never error
  codes nor legal texts — and `ui.*` keys for the interface (`AUTOXIDE_TEXT_OVERRIDES_UI_MAX`, 1000).
  `GET /api/v1/kernel/public/texts` serves them with an `ETag`; modules read them with `TextOverrides::text`.
- Internal tags on records (step 51): modules make a record type taggable (`StartContext::taggable`);
  `/api/v1/kernel/tags` lists, creates, renames, merges and deletes the tenant's tags (`kernel.tags.manage`), and
  `PUT /api/v1/kernel/records/{kind}/{id}/tags` sets a record's tags (writing the record is needed; creating tags
  there can be restricted with the tenant setting `kernel.tags.restricted`). Names are unique ignoring case and
  accents; at most 50 tags per record; event `kernel.record_tags_changed`. Posts and pages carry `tags` and filter
  on `tags_any` / `tags_all`.
- Tenant lists of reasons (step 51): modules declare lists of reason codes (`Module::reason_lists`);
  `GET /api/v1/kernel/reasons/{list}` merges them with the tenant's own labels, order, codes turned off and codes
  added with `PUT /api/v1/kernel/reasons/{list}/{code}` (`kernel.reasons.manage`); codes required by law stay on;
  services check a code with `ReasonCodes::ensure`.
- Partner connections (step 51): the settings of a connection (`<module>.connection.<kind>.<field>`) carry
  `last_used_at` and `last_error`, and `POST /api/v1/kernel/settings/{name}/test` tries the connection now. The mail
  module records each delivery and tests its SMTP server.
- Agents as actors and approvals (step 51, D-365): API keys have a `kind` (`human`, `agent`, `service`); the audit
  log records `actor_kind` `agent`, `service` and `support` besides `user`, and filters on several at once
  (`actor_kind=agent,service`). Commands marked `x-approval: "agent"` (first: deleting a post or page) answer an
  agent's call with `202` and an approval request; a person holding the command's permission approves or rejects
  it (`/api/v1/kernel/approvals`, event `kernel.approval_decided`), and the agent sends the same request again with
  `Autoxide-Approval: <id>`. MCP tools marked `requires_approval_for_agent` refuse agents (`approval_required`).
- Step 37, reports of infringements and consumer complaints (Vietnam — E-commerce Law 2025, Intellectual Property Law, Decree
  85/2021/ND-CP, Consumer Protection Law 19/2023/QH15, Decree 55/2024/ND-CP; check the original texts; guide
  `docs/COMPLIANCE.md`): cases with intake from public forms with anti-spam tokens (`POST /api/v1/compliance/public/reports`,
  `POST /public/complaints`), a one-time tracking code (`GET /public/cases/{id}?token=`), staff intake and handling
  (`GET|POST /cases`, `GET /cases/{id}`, `POST /cases/{id}/entries`, `/restrict`, `/restore`, `/decision` — signed-in person —
  and `/close`), answers of the reported party (`GET /respondent/cases`, `POST /cases/{id}/responses`), deadlines in working
  days from the new legal rule `cases.deadlines` with an hourly reminder schedule `compliance.case_deadlines`, the tenant policy
  `cases.auto_restrict`, and disclosures to authorities that keep only the names of the fields given (`GET|POST /disclosures`).
  Hiding a target goes through the new kernel contract `autoxide_kernel::moderation` (events `compliance.target_restricted` /
  `compliance.target_restored`): `content` answers 451 `content.restricted` (new `ErrorKind::UnavailableForLegalReasons`) and
  leaves the entry out of lists, sitemap, feed and search; `comments` hides the comment and restores its former status, and
  registers the resource type `comments.comment`. Consumer protection: trait `ModerationPolicy` with the legal rule
  `moderation.hide_reasons` (`GET /public/moderation-reasons`) and the complaint channel `GET /public/complaints`. Permissions
  `compliance.cases.read`, `compliance.cases.handle`, `compliance.cases.respond`, `compliance.disclosures.manage`; MCP tools
  `compliance.list_cases`, `compliance.get_case`, `compliance.add_case_note`, `compliance.restrict_case_target`; settings
  `AUTOXIDE_COMPLIANCE_PUBLIC_REPORTS_PER_IP_PER_HOUR`, `AUTOXIDE_COMPLIANCE_CASE_TRACKING_URL`. Decisions D-363, D-364.
- Step 37, AI labels (Vietnam's Law on Artificial Intelligence 134/2025/QH15, from 2026-03-01 — check the decree):
  content entries carry `ai_assisted` (written or edited from AI suggestions), set on `POST /api/v1/content/entries`,
  `PATCH /entries/{id}` and the MCP tools `create_draft` / `update_draft`, copied to the published version and
  returned by the admin, preview and public endpoints; removing it needs `content.publish` (new error
  `content.ai_label_requires_publish`). Media items carry `alt_ai_assisted` (`PATCH /api/v1/media/{id}`,
  `media.update`), also returned with the images of public entries. Decision D-362.
- Notes and activity on any record (step 51): `GET/POST /api/v1/kernel/records/{kind}/{id}/notes` and
  `DELETE …/notes/{note_id}` keep internal notes on any record of the resource directory, for those who can read it
  (`<module>.read`); `mentions` must name users who can read it too, and the event `kernel.record_note_added`
  carries them for notifications. `GET /api/v1/kernel/records/{kind}/{id}/activity` merges the notes with the
  record's history, which the audit module provides (`RecordHistory`).
- Why a permission is missing (step 51): `POST /api/v1/me/can` answers up to 50 `{permission, org_id}` questions
  with `allowed` and, when not, the reason a real request would fail with: `unknown_permission`,
  `module_not_enabled` (with `required_module`) or `missing_permission`.
- Inbox per person and setup checklist (step 51): `POST/DELETE /api/v1/me/work/{key}/snooze` hides a piece of work
  from your inbox until a time; `POST /api/v1/me/work/{key}/assign` assigns it to a user who can see its source
  (`Authenticator::principal_of`, default `None`); `GET /api/v1/kernel/work` shows `assignee_id`, filters
  `assigned=me|nobody` and hides snoozed work unless `include_snoozed=true`. Modules declare setup steps computed
  from their data (`StartContext::setup_step`); `GET /api/v1/kernel/setup` lists those that fit the tenant's
  business model with progress. Content: "publish the first page".
- Step 37, personal data (Vietnam, Personal Data Protection Law 91/2025/QH15, Decree 356/2025/ND-CP — check the
  original texts; guide `docs/COMPLIANCE.md`): processing purposes with legal bases and recipients (`GET|POST
  /api/v1/compliance/purposes`, `PATCH /purposes/{key}`, public `GET /public/purposes`), retention of each kind of
  personal data against the legal rule `privacy.retention_limits` (`GET /retention`; new kernel hook
  `Module::retention` with `autoxide_kernel::privacy::{RetentionPolicy, RetentionCatalog}`, declared by `compliance`,
  `auth`, `forms`, `comments`, `notifications`, `media`), the processing register (`GET /processing-register`), data
  residency per tenant (`GET|PUT /residency`; kernel columns `kernel_tenants.data_residency`,
  `kernel_placements.country_code`, command `autoxide placement country`, error `tenant_residency_violation` when
  the placement or a move does not meet it), personal data breaches with a 72-hour deadline from detection, reminders
  by mail to the `incident.alert_emails` policy every 15 minutes at each milestone, and draft notifications to the
  authority and to the people affected (`GET|POST /incidents`, `GET|PATCH /incidents/{id}`,
  `POST /incidents/{id}/entries`, `GET /incidents/{id}/draft`; runbook in `docs/COMPLIANCE.md`), and the register of
  data subject requests received through other channels with due dates as dated data (rule
  `privacy.subject_requests`; `GET|POST /subject-requests`, `GET|PATCH /subject-requests/{id}`,
  `POST /subject-requests/{id}/fulfil` exporting through every module or erasing the contact from the consent
  ledger). Deleting an account now erases its verified phone number in `compliance`, and the personal data export
  has a `compliance` part. Permissions `compliance.privacy.manage`, `compliance.incidents.manage`; doctor checks
  `compliance.retention`, `compliance.data_residency`, `compliance.privacy_deadlines`; MCP tools
  `compliance.purposes`, `compliance.retention`, `compliance.processing_register`, `compliance.incidents`,
  `compliance.open_incident`, `compliance.add_incident_entry`, `compliance.incident_draft`,
  `compliance.subject_requests`, `compliance.record_subject_request`.
- Step 37, advertising tracking tags and cookie consent (D-235): built-in providers (GA4, Google Tag Manager, Google
  Ads, Meta Pixel, TikTok Pixel, Zalo) where the tenant only enters the ID (`GET /api/v1/compliance/tracking-providers`,
  `GET|POST /tracking-tags`, `GET|PATCH|DELETE /tracking-tags/{id}`), a cookie banner per website with consent
  categories and a policy version raised when categories or active providers change (`GET|PUT
  /cookie-settings/{org_id}`, `GET /cookie-consents/stats`), public `GET /public/consent-config` returning only the
  tags of the categories the visitor accepted (none by default), the banner texts (reject as prominent as accept,
  legal text not overridable) and `csp_hosts`, and public `POST /public/cookie-consents` recording anonymous proof
  (random id, categories, version, hashed network block; signed-in visitors also in the consent ledger). Active
  providers are listed as data recipients in `GET /public/purposes`. Permission `compliance.tracking.manage`, setting
  `AUTOXIDE_COMPLIANCE_COOKIE_CONSENTS_PER_IP_PER_HOUR`, MCP tool `compliance.tracking_tags`.
- Advanced search and open by code (step 51): `GET /api/v1/kernel/find?q=` understands `is:<type>`, `field:value`,
  `>`, `<`, `>=`, `<=`, `from..to`, `-` to exclude and quoted phrases (`SearchQuery`), and `scope=node|subtree|accessible`;
  parts no searched type understands come back in `ignored`. Posts and pages understand `status`, `kind`, `locale`,
  `updated` and `created`. `GET /api/v1/kernel/resolve?code=` opens the first record a module recognises by its code
  (`StartContext::code_resolver`; posts and pages by slug or address), with the same 404 for "none" and "not yours".
- Bulk actions (step 51): modules declare actions on a list (`StartContext::bulk_action`, `bulk` module of the
  kernel); `POST /api/v1/kernel/bulk/{resource}/{action}` takes `ids` (up to 500) or a `filter` with
  `expected_count` (409 `kernel.bulk_count_changed` when the matches changed) and an `Idempotency-Key`, and runs
  the action in a background job with the requester's permissions; the job's result lists what happened to each
  record; `dry_run` lists the records it would act on without doing anything. Posts and pages can be archived,
  comments approved, rejected, marked as spam or deleted, and newsletter subscribers blocked, unblocked or deleted
  in bulk.
- Step 37, mandatory page templates in `content` (Vietnam; every text says it needs review by a legal professional):
  owner information, personal data protection, returns, shipping, payment, inspection, complaints, terms of use,
  general conditions, and for a marketplace its regulations, the seller agreement and seller information, in English
  and Vietnamese (`modules/content/templates/legal/`). `GET /api/v1/content/templates`,
  `POST /api/v1/content/templates/{key}/drafts` make a draft page filled with the unit's legal profile (from
  `compliance` through the new `LegalProfiles` contract) and the given `variables`, through the kernel template engine,
  values only ever becoming text; errors `content.template_not_found`, `content.template_variables_missing`; MCP
  `content.legal_templates`, `content.draft_from_template`. New contract `autoxide_content::api::PublishedEntries`
  (snapshot of a published entry).
- Step 37, website legal profile and the Ministry of Industry and Trade (Vietnam, Decree 52/2013 as amended by Decree
  85/2021 — check the original texts; guide `docs/COMPLIANCE.md`): legal (owner) profiles per tenant and per unit
  (`GET|POST /api/v1/compliance/legal-profiles`, `GET|PATCH /legal-profiles/{id}` with `ETag` / `If-Match`,
  `GET /legal-profiles/{id}/template-variables`; address checked by `address`), websites by domain with kind
  `sales` (notification, blue logo) or `platform` (registration, red logo) (`GET|POST /websites`,
  `GET|PATCH /websites/{id}`), mandatory pages linked to a website (`PUT|DELETE /websites/{id}/pages/{page_kind}`),
  a checklist that is versioned data (rules `moit.checklist.sales` / `moit.checklist.platform`;
  `GET /websites/{id}/checklist`), a draft dossier filled from the data (`GET /websites/{id}/dossier`: declaration
  fields, Markdown drafts of the declaration, service project plan and operating regulations), status and logo recorded
  by hand (`POST /websites/{id}/status`; the logo code is parsed strictly and rebuilt), public
  `GET /public/badge` and `GET /public/owner` for the interface. Permissions `compliance.legal.read`,
  `compliance.legal.manage` (scoped by unit); events `compliance.legal_profile_updated`, `…website_created`,
  `…website_updated`, `…website_status_changed`; MCP `compliance.legal_profiles`, `…websites`,
  `…website_checklist`, `…website_dossier`, `…set_website_status`; contracts `ComplianceFacts` / `Fact` (other modules
  answer checklist items) and `LegalProfiles` (template variables); `autoxide doctor` check
  `compliance.moit_readiness` (warning only). Error codes `compliance.profile_not_found`, `compliance.profile_exists`,
  `compliance.website_not_found`, `compliance.domain_taken`, `compliance.logo_snippet_invalid`. Selling before the
  procedure is done is labelled, not blocked (D-358).
- List exports (step 51): modules declare exportable lists (`StartContext::export_source`, `list_exports`
  module of the kernel); `POST /api/v1/kernel/exports {resource, params, columns}` checks the filters against
  the list's schema and writes a CSV file (protected against CSV injection, `autoxide_kernel::csv`) in a background
  job that reads with the requester's permissions; download it from `GET /api/v1/kernel/jobs/{id}/file` until
  it expires (`AUTOXIDE_JOBS_FILE_RETENTION_DAYS`, 7 days by default). Posts and pages can be exported.
- Filter schemas and saved views (step 51): every list endpoint carries `x-autoxide-list` (its id) and
  `x-autoxide-filters` (name, type, allowed values and operator of each filter) in the API document, generated
  from its own query parameters. `GET/POST /api/v1/me/views` and `PATCH/DELETE /api/v1/me/views/{id}` save list
  views (filters, sort, columns, grouping, density) checked against that schema; views shared with a unit or the
  whole tenant need `kernel.views.share`.
- Background jobs (step 51): modules track the jobs people start (`job::runs::track`, with `progress` and
  `set_result`); `GET /api/v1/kernel/jobs?status=` and `GET /api/v1/kernel/jobs/{id}` show status, progress,
  who asked and the last error (your own jobs, or every job with `kernel.jobs.read`), and `POST
  /api/v1/kernel/jobs/{id}/retry` (`kernel.jobs.manage`) runs a failed job again and records an audit event. The
  CSV export of form submissions is tracked.
- Step 37, account verification for posting (Vietnam, Decree 147/2024 — check the original text): verification levels
  `none` / `phone` / `identity` (identity = verified KYC profile). `GET /api/v1/compliance/me/verification`,
  `POST /me/phone-verifications` (6-digit SMS code through `dyn SmsSender`; Vietnamese mobile numbers only, from the
  new version 2 of the `posting.phone_countries` rule; limited per number, account and IP), `GET
  /me/phone-verifications/{id}`, `POST /me/phone-verifications/{id}/confirm` (single use, expiry, attempt limit,
  `posting.max_accounts_per_phone`), `DELETE /me/phone`; MCP `compliance.account_verification`; events
  `compliance.phone_verified`, `compliance.phone_removed`; new contracts `AccountVerification` and `PostingGate`
  (policies `posting.comments|reviews|livestream`). Error codes `compliance.verification_required`,
  `compliance.otp_invalid`, `compliance.otp_attempts_exceeded`, `compliance.otp_throttled`,
  `compliance.phone_not_allowed`, `compliance.phone_in_use`, `compliance.challenge_not_found`,
  `compliance.sms_timeout`. Settings `AUTOXIDE_COMPLIANCE_OTP_TTL_SECONDS`, `…_OTP_MAX_ATTEMPTS`,
  `…_OTP_PER_PHONE_PER_HOUR`, `…_OTP_PER_USER_PER_DAY`, `…_OTP_PER_IP_PER_HOUR`. `compliance` now registers the
  kernel's `PostingVerifier`, so `AUTOXIDE_COMMENTS_VERIFIED_ONLY_TYPES` checks real phone / identity verification,
  and a tenant's `posting.comments` policy other than `none` makes every comment target need it (kernel:
  `PostingVerifier::required_everywhere`, default `false`). No real SMS provider connector yet (test fake only).
- Step 36 finished — exchange rates, printing, accounting exports, record keeping:
  - Exchange rates with effective dates per currency pair in the ledger: `GET|POST /api/v1/ledger/exchange-rates`,
    `GET /exchange-rates/effective?base=&quote=&on=`, `POST /exchange-rates/fetch` (new kernel trait
    `ExchangeRateSource`, testkit `FakeExchangeRateSource`), MCP `ledger.exchange_rate`, `ledger.record_exchange_rate`.
    Entries in a currency other than the book's are converted with the rate of their day (or the rate the caller
    passes, `NewEntry::exchange_rate`) and keep it on every line; foreign-currency documents keep the rate of their
    issue date (`exchange_rate`, `exchange_rate_id`, `base_total`; `invoices.rate_missing` without one).
    `dyn Ledger` gains `exchange_rate`, `book_currency` and `journal`.
  - Kernel template engine `autoxide_kernel::template` (`minijinja`, sandboxed: no files or other templates, limits
    on size, steps and output, HTML-escaped values, no `safe` filter, variable check on save with every problem at
    once — `template.syntax_error`, `template.unknown_variable`, `template.required_variable_missing`,
    `template.limit_exceeded`); new setting `AUTOXIDE_TEMPLATE_MAX_BYTES`.
  - Print templates per tenant, unit, document kind and language: `GET|POST /api/v1/invoices/templates`,
    `GET|PUT|DELETE /templates/{id}`, `POST /templates/preview`, `GET /template-defaults`; print with
    `GET /documents/{id}/render?format=html|pdf&locale=vi|en` (PDF in a fixed A4 layout with an embedded font for
    Vietnamese), `Invoices::render` for other modules, MCP `invoices.print`. New permission `invoices.templates_manage`.
  - Accounting exports of a period as CSV or XLSX (`generic_journal`, `vn_double_entry`, `generic_documents`):
    `GET /export-profiles`, `GET|POST /exports`, `GET /exports/{id}`, `GET /exports/{id}/download`, job
    `invoices.build_export`, event `invoices.export_ready`, MCP `invoices.create_export`, `invoices.export`, permission
    `invoices.export`. Account numbers follow the Vietnamese chart of accounts (`modules/ledger/data/vn-accounts.json`,
    to be checked by an accountant).
  - Record keeping: `POST|GET /invoices/archives` (permission `invoices.archive`) writes the journal, every document
    and a SHA-256 manifest outside the tenant's folder so it outlives tenant deletion; the daily job
    `invoices.purge_expired` removes consumer buyers' personal data from documents past their retention date and, for
    deleted tenants, deletes expired documents — never one still inside its retention period.
  - Guide `docs/MONEY.md` (and `MONEY.vi.md`): ledger, payments, flow modes, VietQR, documents, exchange rates,
    printing, exports, retention, writing partner connectors.
- Summary figures (step 51): modules declare figures with a mandatory definition (`StartContext::summary_metric`);
  `GET /api/v1/kernel/summary?group=` returns those the caller may see, each with how it is computed in the
  caller's language. Figures: comments waiting, new submissions, entries waiting for a review, media items,
  newsletter subscribers, addresses never mailed.
- Recent activity (step 51): events can carry a readable sentence (`EventInfo::activity`); `GET
  /api/v1/audit/activity` lists them, translated, for callers who may read that kind of record — no `audit.read`
  needed.

- Search across modules (step 51): modules declare finders for their record types
  (`StartContext::finder_source`); `GET /api/v1/kernel/find?q=` returns matches grouped by type (posts and pages,
  media, staff), with or without accents, only from types the caller may read at the chosen unit.

- Work inbox (step 51): modules declare work sources computed from their data (`StartContext::work_source`);
  `GET /api/v1/kernel/work` lists the work from the sources the caller may see, most urgent first (a slow or
  failing source is skipped and named in `incomplete`), `GET /api/v1/kernel/work/counts` counts it by source for
  menu counters. Sources: comments waiting for approval, new form submissions, entries waiting for a review.

- Money flows in the ledger (step 36): units choose how money flows — `self_collect`, `partner_collect` (a licensed
  partner collects for the marketplace) or `split_at_gateway` — with `GET|PUT /api/v1/ledger/flow-settings/{org_id}`
  (inherited down the tree; where cash on delivery goes, never to the marketplace operator). Modules record sales,
  marketplace fees (VAT split), tax withheld for household sellers (rates from the `tax` pack), refunds and partner
  fees through `Ledger::settle`; the seller's share is held until the return window ends (`GET /holds`,
  `POST /holds/{id}/release`, job every 5 minutes) and paid out through the new kernel trait `PayoutGateway`
  (`GET|POST /payouts`, `GET /payouts/{id}`; a refused payout puts the money back). VietQR bank transfers:
  `POST /payments/vietqr` returns the VietQR code and a transfer code, `GET|POST /bank-accounts`, and the new kernel
  trait `BankFeed` reports transfers (`POST /bank-feeds/{provider}` or polling every
  `AUTOXIDE_LEDGER_BANK_FEED_POLL_SECONDS`) that are matched by code and amount; differences go to the exceptions.
  Entries show `sequence` and `sealed_at`; `GET /books/{id}/seal-status`; `Ledger::balances` for many accounts at once.
  New permissions `ledger.settings_manage`, `ledger.payouts_create`, `ledger.holds_release`; events
  `ledger.payout_sent`, `ledger.payout_failed`, `ledger.hold_released`; MCP tools `ledger.flow_settings`,
  `ledger.holds`, `ledger.release_hold`, `ledger.payouts`, `ledger.create_payout`, `ledger.create_vietqr_payment`.
  The testkit has `FakePayoutGateway` and `FakeBankFeed`. Real bank feeds and payout partners are separate modules.
- Navigation for admin interfaces (step 51): `GET /api/v1/kernel/navigation?org_id=` and MCP `kernel.navigation`
  return the groups and screens modules declare (`Module::navigation`), filtered by the modules on for the tenant,
  the caller's permissions at the unit and the plan (`locked` screens need a feature the plan lacks), with labels
  in the caller's language and an `ETag`. Every module declares its screens; platform groups only show to
  platform staff.

- Tenants sign up by themselves (step 35): `POST /api/v1/plans/signups` (no sign-in, anti-spam form token, always
  `202`), a mail with a link valid 24 hours, `POST /signups/confirm` (records acceptance of the platform's terms of use
  and privacy policy in `compliance`), identity checks through `compliance` for plans that `requires_kyc`, then the
  same provisioning staff use — the person is invited as the new tenant's administrator. `GET /signups/{id}?token=`
  follows it; platform staff list sign-ups with `GET /signups` and MCP `plans.list_signups`. Plans get `self_signup`.
  Off by default: new settings `AUTOXIDE_PLANS_SIGNUP`, `AUTOXIDE_PLANS_SIGNUP_URL`,
  `AUTOXIDE_PLANS_SIGNUP_RETURN_URL`. New events `plans.signup_created`, `plans.signup_completed`,
  `plans.signup_rejected`. See `docs/PLANS.md`.
- Entries embed records of other modules (step 51): a body node `embed` with `kind` and `id` (e.g. a product) is
  checked when saved (the type must be registered, the record must exist); public reads return `embeds` keyed
  by `<kind>:<id>` with the title, summary, path and image of each record that is still public.

- New module `notifications` (step 37): notification kinds declared by modules through `Notifier` (security,
  transactional, advertising), sent over email, SMS, Zalo ZNS, web push, mobile push and an in-app inbox
  (`/api/v1/notifications/me/inbox`, unread count, mark read). People choose what they get (`/me/preferences`;
  security notifications cannot be turned off). Advertising needs a consent in the `compliance` ledger, checked again
  right before sending; it waits for the allowed hours and carries the advertising label — both legal rules with
  effective dates (`notifications.send_windows`, `notifications.marketing_labels`) — and advertising emails carry
  `List-Unsubscribe` and a link to `POST /public/unsubscribe`. Tenant texts per kind, channel and language
  (`/templates`), a send log (`/messages`), push subscriptions and device tokens (stored encrypted), and notices from
  platform staff to the admins of every tenant (`POST /platform-notices`); the `plans` module uses it to tell tenant
  admins when a subscription is past due or suspended or close to a limit. Kernel traits `ZnsSender`,
  `WebPushSender`, `MobilePushSender` (providers are separate modules; the testkit has fakes) and `auth` trait
  `TenantAdmins`. New settings `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS`, `…_INBOX_RETENTION_DAYS`,
  `…_UNSUBSCRIBE_URL`, `…_PER_RECIPIENT_PER_HOUR`. See `docs/NOTIFICATIONS.md`.
- `GET /api/v1/kernel/whats-new` (no sign-in): the changelog of the running server by version. `GET
  /api/v1/kernel/ops/alerts` (platform staff): the `autoxide doctor` checks that are not fine, with what to do.
- Tenant setting `kernel.business_model` (`independent`, `multi_store`, `chain`, `marketplace`, `saas`). Tenant
  setting `kernel.public_url` now takes effect: links in mails sent for the tenant (sign-in links, invitations,
  password resets, email checks, newsletter and comment confirmations) open on the tenant's site.

- `GET /api/v1/audit?actor_kind=user|system|public`; `GET /api/v1/newsletter/subscribers?sort=email|status` (emails
  sort byte by byte, the same on SQLite and PostgreSQL).

- New module `compliance` (step 37): identity verification (KYC) through a provider (`IdentityVerifier`, callbacks
  checked by signature, processed in the background) or by manual review (signed-in reviewers only); duplicate
  documents wait for review; only the result, the provider reference, the verified name and the last four digits are
  kept. Legal rules are dated data (bundled `vn` pack, imported by platform staff with `POST /api/v1/compliance/rules`);
  selling, livestreaming and affiliate marketing require a verified identity from 1 July 2026. Versioned legal documents
  with translations, a SHA-256 of each text and proof of acceptance (`/api/v1/compliance/documents`,
  `/me/pending-acceptances`, `/me/acceptances`, public `GET /public/documents/{kind}`); a consent ledger per purpose
  (`/me/consents`). Other modules use it through `KycGate`, `AcceptanceGate`, `ConsentLedger` and `ComplianceRules`.
  New setting `AUTOXIDE_COMPLIANCE_KYC_CALLBACK_RETENTION_DAYS`. The legal bases are recorded but must be checked
  against the original texts by a legal professional.

- Admin interface requests (W-059 of the web): `q` on `GET /api/v1/content/redirects` (old path or target, any case,
  with or without accents); `ids` on `GET /api/v1/forms/{id}/submissions/export` to export picked submissions;
  `POST /api/v1/forms/{id}/duplicate`; `POST /api/v1/auth/users/{id}/email/verification` to send a user's
  verification mail again.

- Subscription billing (step 35): each billing period becomes an invoice the operator issues to the tenant
  (numbered with no gaps, taxes computed — `AUTOXIDE_PLANS_TAX_CATEGORY`, booked in the operator's ledger); tenants
  pay online with `POST /api/v1/plans/billing-periods/{id}/pay` (the operator's payment partner, checkout page
  returned), and the period is marked paid when the partner reports the payment. Billing periods show their
  `invoice_id`. Voiding a period cancels its invoice. `plans` is now registered after `invoices`.

- Admin interface requests (17/11): `created_by_name` on content revisions (`GET /api/v1/content/entries/{id}/revisions`
  and one revision); `GET /api/v1/menus/{id}?include=targets` says how the object of each item stands (`public`,
  `not_public`, `missing`, `unknown_kind`, with the title and path of public ones); `POST /api/v1/menus/import-content`
  imports the old menus of module `content` over REST, with `dry_run`.

- New module `invoices` (step 36): accounting documents. Series (symbols) per unit, kind and year
  (`/api/v1/invoices/series`); draft documents with taxes computed by the tax engine (`/api/v1/invoices/documents`);
  issuing gives the next number of the series with no gaps, even when issued at the same time, books the sale in the
  ledger and sends the e-invoice through a provider (kernel trait `autoxide_kernel::einvoice::EInvoiceProvider`,
  `FakeEInvoiceProvider` in the testkit) — also cash register invoices, and invoices issued on behalf of a seller under
  a mandate (`/api/v1/invoices/mandates`). A refused e-invoice is sent again with the same number; issued documents
  are corrected by adjustment or replacement, or cancelled, and are never deleted (kept at least 10 years). MCP
  `invoices.documents`, `invoices.document`, `invoices.create_draft`, `invoices.issue`. Other modules use
  `autoxide_invoices::api::Invoices`.

- Payments through licensed partners (step 36): kernel trait `autoxide_kernel::payment::PaymentGateway` (connector
  modules contribute it; tests use `FakePaymentGateway` from the testkit). The `ledger` module creates payments
  (`POST /api/v1/ledger/payments`, the partner's checkout page comes back; sending the same `reference` again after a
  partner timeout retries safely), receives signed partner webhooks (`POST /api/v1/ledger/webhooks/{provider}`,
  checked on the raw body, stored once, processed in the background), books collected and refunded money,
  refunds (`POST /api/v1/ledger/payments/{id}/refunds`, never more than collected), expires unpaid payments
  (`AUTOXIDE_LEDGER_PAYMENT_EXPIRY_MINUTES`) and reconciles each day with the partner statement
  (`POST /api/v1/ledger/reconciliations`); differences wait in `GET /api/v1/ledger/exceptions` for a person. Events
  `ledger.payment_succeeded` and friends let modules react. MCP `ledger.payment`, `ledger.exceptions`,
  `ledger.resolve_exception`. The server never holds buyers' money.

- New module `ledger` (step 36): a double-entry ledger. Each organization unit keeps a book; accounts by purpose
  (`cash.bank`, `revenue.sales`, `payable.seller_held`… or `<module>.<name>`), per counterparty and currency, with an
  optional floor; entries are append-only (debits equal credits, one currency) and corrected by reversing them
  (`POST /api/v1/ledger/entries/{id}/reverse`); balances stay exact under concurrent writes on SQLite and Postgres.
  Monthly periods close for good (`POST /api/v1/ledger/periods/{id}/close`) with closing balances kept, balances at a
  day (`GET /api/v1/ledger/accounts/{id}/balance?as_of=`) and a trial balance (`GET /api/v1/ledger/trial-balance`).
  Entries are sealed in a hash chain; `autoxide doctor` reports a changed or removed entry (`ledger.chain`) and
  balances that differ from their lines (`ledger.balances`). Ledger tables are kept when a tenant is deleted for good
  (accounting records). MCP `ledger.balance`, `ledger.entries`, `ledger.trial_balance`, `ledger.post_entry`. Other
  modules post through `autoxide_ledger::api::Ledger`.

- New module `tax` (step 36): taxes from data. Tax categories and rates with effective dates, withholding rates
  for platforms and rules come in a tax data pack; the Vietnam pack ships with the server (VAT 0/5/10%, the 8% rate
  until 2026-12-31, a special consumption tax sample, marketplace withholding for household businesses — every rate
  with its legal basis, to check before production use) and is imported by itself. `POST /api/v1/tax/quote` computes
  the taxes of a document (exclusive or inclusive prices; rounded once per rate, lines always add up), `POST
  /api/v1/tax/withholding` the taxes a platform withholds; tax profiles per organization unit, inherited down the
  tree (`/api/v1/tax/profiles/{org_id}`); `GET /api/v1/tax/rates`, `/withholding-rates`, `/rules`, `/packs`; MCP
  `tax.quote`, `tax.rates`; `autoxide task tax.import_pack`; `autoxide doctor` warns about rates ending with no rate
  after them (`AUTOXIDE_TAX_EXPIRY_WARNING_DAYS`). Other modules use `autoxide_tax::api::TaxEngine`.

- Create a tenant on a plan in one call: `POST /api/v1/plans/provisionings` (platform staff, new permission
  `plans.provision`; MCP `plans.provision_tenant`, `plans.get_provisioning`) creates the tenant, its subscription, the
  sample data of the modules the plan turns on, and invites its administrator; it runs in the background, failed
  steps can be retried (`POST …/{id}/retry`), and `GET /api/v1/plans/provisionings` lists them. From the server:
  `autoxide tenant create … --plan <id> --admin-email …`. Modules supply sample data with `Module::sample_data`.

- Delete a tenant and its data for good: `POST /api/v1/kernel/tenants/{id}/erase` (platform staff with the new
  permission `kernel.tenants.delete`; the tenant must be suspended, and its slug sent again as `confirm`). Rows and
  files of the tenant are deleted, its domains released; the tenant stays listed with status `deleted` and requests
  to it answer `404 tenant_not_found`. Tables modules must keep (accounting records) are declared with
  `Module::retained_tables`. A subscription that reaches the end of its retention period now deletes the tenant this
  way (it was only suspended).

- Billing profile of a tenant (legal name, tax code, email for invoices, phone, address):
  `GET/PUT /api/v1/plans/billing-profile`, and `GET /api/v1/plans/tenants/{tenant_id}/billing-profile` for platform
  staff. Billing reminders go to its email when the subscription has no `billing_email`.
- For platform staff: `GET /api/v1/plans/tenants/{tenant_id}/billing-periods`, `GET
  /api/v1/plans/tenants/{tenant_id}/entitlements`, `GET /api/v1/plans/overrides` (every tenant), `subscriber_count` on
  plans, `tenant_id` filter on `GET /api/v1/plans/subscriptions`. Subscriptions include `plan_code` and `plan_name`.
- `GET /api/v1/kernel/tenants?expand=subscription,usage` now fills `subscription` and `usage` when the `plans` module
  is installed (they were always `null`).
- `GET /api/v1/auth/support-grants` without `tenant_id` lists the newest grants of every tenant;
  `GET /api/v1/auth/support-grants/allowed?tenant_id=` tells whether a tenant lets platform staff in;
  `GET /api/v1/kernel/client-config` has `auth.support_access_max_hours`.

- `POST /api/v1/kernel/placements/migrations` (platform staff, MCP `kernel.migrate_placements`): migrate the tenant
  databases from the API — `dry_run` lists the pending migrations, otherwise a run goes on in the background
  (`GET …/migrations/{id}`, `GET …/migrations`). One run at a time.
- `GET /api/v1/auth/roles/counts` (MCP `auth.count_role_members`): how many people hold each role.
- `PATCH /api/v1/kernel/tenants/{id}` takes a `reason`, kept with the change in the audit log; suspending a tenant
  from `plans` now records its reason there too.
- `GET /api/v1/auth/me/memberships` (and `/users/{id}/memberships`) include `org_name` and `org_unit_type`, so a user
  who cannot read the organization tree still sees where they work.
- `GET /api/v1/auth/delegations/tenants`: a parent tenant lists the tenants below it, to choose where a delegation
  goes.
- `GET /api/v1/kernel/client-config` has an `auth` section: `login_link`, `passkeys`, `self_registration`, so a
  sign-in page shows only the ways the server allows.
- Support access grants include `staff_name`, so a tenant sees who may enter its data.
- `GET /api/v1/auth/memberships/counts` (MCP `auth.count_memberships`): how many people work in every organization
  unit — `direct` and `total` (including people on the units above) — without reading every membership.
- `GET /api/v1/organizations/settings` gives each setting's `schema` (JSON Schema of its value: `type`, `enum`,
  `pattern`…), so interfaces show the right input. Modules declare it with `OrgSetting::with_schema`.
- `GET /api/v1/organizations/public/site`: the public profile of the website being visited — the unit its domain is
  bound to (or `?site=`), else the whole tenant — so a store's own domain shows the store, not the head office.
- Plans can cap organization units per unit type: `"organizations.units.store": 2` next to the overall
  `organizations.units`. Modules declare such limits with `Limit::per` and reserve parts with
  `reserve_part` / `confirm_part` / `release_part`; `GET /api/v1/kernel/modules` shows `parts`, and
  `GET /api/v1/plans/entitlements` lists the per-part use.
- For module authors (step 36): `autoxide_kernel::numbering` hands out gapless sequential numbers (invoice and receipt
  numbers) inside the caller's write transaction — concurrent requests get 1, 2, 3… with no duplicates, and a rolled
  back transaction does not use up a number; `rows::lock_one_shared` takes a shared row lock; `StartContext::contribute`
  / `contributions` let several modules supply the same trait (e.g. one payment gateway connector each).
- Export all the data of a tenant as one JSON Lines file, in the background: `POST /api/v1/kernel/tenants/{id}/exports`
  (platform staff, or the tenant's own administrators with the new permission `kernel.data.export`), status, download
  with a bearer token or a 24-hour link; MCP tools `kernel.export_tenant`, `kernel.get_tenant_export`. Secrets and
  password hashes are left out; started automatically when a subscription is canceled; kept
  `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS` (30).
- New module `plans` (step 35): sell the software by plan without code changes. A plan is data — modules, features,
  limits and prices — with add-ons and per-tenant overrides; tenants without a subscription get the default plan, and
  with no default plan nothing changes. `GET /api/v1/plans/entitlements` tells a user interface what the tenant may
  use; platform staff manage plans and subscriptions under `/api/v1/plans` (`plans.plans.*`,
  `plans.subscriptions.*`) and over MCP. Modules declare features and limits (`Module::features`, `Module::limits`),
  and reserve, confirm and release limits through the kernel's `EntitlementsHandle`; reservations are atomic on
  both databases. The kernel enforces the plan: endpoints of a module the tenant's plan does not include answer
  `403 module_not_enabled`, its MCP tools are hidden, its jobs wait (`AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS`, not counted
  as attempts) and its event handlers are skipped; a suspended or canceled subscription makes the tenant read-only
  (`403 tenant_read_only` on writes). Limits wired so far: `organizations.units` (units besides the root, archived ones
  not counted), `auth.members` (people holding a role), `files.storage_bytes`, `kernel.api_requests` (requests per
  month, recorded every minute; `429 quota_exhausted` only when the plan sets a maximum); features `auth.api_keys` and
  `content.ai_suggestions`. Held reservations expire and usage is reconciled with the real counts daily.
  Subscriptions have a lifecycle run by jobs — trial, active, past due (grace), suspended (read-only), canceled
  (read-only, data kept), deleted — with billing periods paid by hand for now (`mark-paid`, `void`), reminder mails,
  self-service change (upgrades at once with a prorated period, downgrades at period end), cancel and resume, and a
  way for platform staff to suspend a tenant completely. The tenant list filters by `subscription_status` and
  `near_limit`. Operator guide: `docs/PLANS.md`. The module catalog lists each module's features, limits, `always_enabled` and `requires`.
- Decimal numbers for calculating with money (tax rates, exchange rates, quantities) in
  `autoxide_kernel::decimal`: `Money::apply_rate`, `Money::convert`, `Money::to_decimal` / `from_decimal`, each with
  an explicit `Rounding`; decimals are strings in JSON (`DecimalString`, error `decimal.invalid`) and text in the
  database. Amounts are still stored as integers of minor units.
- Security headers on every response, including errors, health checks and `/mcp`:
  `X-Content-Type-Options: nosniff`, `Referrer-Policy` (`AUTOXIDE_HTTP_REFERRER_POLICY`, default `no-referrer`),
  `X-Frame-Options: DENY` and a strict `Content-Security-Policy` (the API reference page gets its own);
  `Strict-Transport-Security` when `AUTOXIDE_HTTP_HSTS_SECONDS` is set. A header a handler sets itself is kept;
  `AUTOXIDE_HTTP_SECURITY_HEADERS=false` turns them off. `autoxide doctor` reminds you of HSTS when the public URL
  is `https://`. Downloads from `files` and `media` now carry the stricter common policy.
- New module `address`: the official list of administrative units shared by every tenant
  (Vietnam after the 2025 merger: provinces and communes, no districts), imported from the
  official source with `autoxide task address.import path=<dir>` (a new list closes and opens
  units by date; importing again changes nothing); public `GET /api/v1/address/provinces`,
  `/provinces/{code}/communes`, `/units`, `/units/{code}` (search without accents, `ETag`, one-day
  cache), `POST /api/v1/address/validate`; MCP tools; `autoxide doctor` shows the list in use. See
  `docs/ADDRESS.md`. Ships the Vietnamese list in force from 2025-07-01 (34 provinces, 3,321 communes):
  import it with `autoxide task address.import`.
- `organizations`: public profile of a unit — `GET`/`PATCH /api/v1/organizations/units/{id}/public-profile`
  (`organizations.profile.manage`): shown or not, display name, checked address, opening hours,
  special days, pickup, cover image; public `GET /api/v1/organizations/public/stores` (`ETag`);
  object type `organizations.store` for website menus; event `organizations.public_profile_updated`.

- `auth`: platform staff enter a tenant's data only with a time-limited support access grant
  (D-190): `POST`/`GET /api/v1/auth/support-grants`, `DELETE /api/v1/auth/support-grants/{id}`
  (`auth.support.grant`, platform tenant), `GET /api/v1/auth/support-access`,
  `DELETE /api/v1/auth/support-access/{id}` for the tenant (`auth.support_access.read`,
  `auth.support_access.revoke`), setting `auth.support_access`, `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS`;
  events `auth.support_access_granted`, `started`, `revoked` in the tenant's audit log.

- `auth`: invite people by email with roles at a unit — `GET`/`POST /api/v1/auth/invitations`,
  `DELETE /api/v1/auth/invitations/{id}`, `POST /api/v1/auth/invitations/{id}/resend`,
  `POST /api/v1/auth/invitations/accept` (permission `auth.invitations.manage`; settings
  `AUTOXIDE_AUTH_INVITATION_URL`, `AUTOXIDE_AUTH_INVITATION_DAYS`), MCP tools
  `auth.create_invitation`, `auth.list_invitations`, `auth.revoke_invitation`, and the command
  `autoxide user invite --email … --role … [--org …] [--tenant …]`. Events
  `auth.invitation_created`, `auth.invitation_accepted`, `auth.invitation_revoked`.

- `auth`: sign in with a link sent by email (off by default: `AUTOXIDE_AUTH_LOGIN_LINK`,
  `AUTOXIDE_AUTH_LOGIN_LINK_URL`, `AUTOXIDE_AUTH_LOGIN_LINK_MINUTES`) — `POST /api/v1/auth/login/link`
  (same answer whether or not the email exists; optional `bind_device`) and
  `POST /api/v1/auth/login/link/confirm` (two-step sign-in still applies). Event
  `auth.login_link_used`; sessions show `sign_in_method: email_link`.

- `auth`: customer accounts (`realm: customer`) separate from staff in each tenant — register and
  sign in with `"realm": "customer"` (setting `auth.customer_registration` per tenant), no
  permission; `GET /api/v1/auth/customers`, `GET`/`PATCH /api/v1/auth/customers/{id}`
  (`auth.customers.read`, `auth.customers.manage`). Password reset takes `realm`.
- `auth`: delegation down a chain of tenants — `GET`/`POST /api/v1/auth/delegations`,
  `DELETE /api/v1/auth/delegations/{id}` (`auth.delegations.read`, `auth.delegations.manage`): holders
  of a parent's role work in a child with the header `Autoxide-Tenant`; `GET /api/v1/auth/me/tenants`
  lists where you can work. Events and the audit log record how the person came in
  (`actor_access`: `direct`, `delegation`, `support`). For module authors: every module's events
  table gets the migration `outbox_access_migration`; `Authenticator::enter` decides who may enter
  another tenant.

- `auth`: `POST /api/v1/auth/me/reauth` gives a short-lived, single-use confirmation token (by
  password, authenticator code, passkey or a mail) that sensitive changes accept as `reauth_token`
  instead of `current_password` — creating an API key, changing the email, turning on two-step
  sign-in, adding a passkey, deleting the account (new setting `AUTOXIDE_AUTH_REAUTH_MINUTES`).
  `PATCH /api/v1/auth/me` changes your name, preferred language and time zone; `GET /api/v1/auth/me`
  gives `locale`, `time_zone` and `mfa_required`. Roles take `requires_mfa` (also the built-in
  `admin` role): their permissions apply only once the account has two-step sign-in. Mails sent
  later use the preferred language.

- Websites of organization units have their own addresses and languages: two units can both
  publish `/about` (the website shows the one of the nearest unit; slugs and addresses are unique
  per unit), and the new setting `organizations.languages` (list, first is the default) sets the
  languages a unit's website offers — used by the public endpoints of `content` (posts, resolve,
  sitemap, feed, search) and `menus`. Public search (`GET /api/v1/content/public/search`) takes
  `site` and shows only what that website shows.

- `organizations`: settings that units inherit down the tree. `GET /api/v1/organizations/settings`
  lists them; `GET /api/v1/organizations/units/{id}/settings` gives the value in force at a unit and
  where it comes from (the unit, a unit above, or the default); `PUT` and `DELETE
  /api/v1/organizations/units/{id}/settings/{key}` set and clear one (new permission
  `organizations.settings.write`, new event `organizations.setting_changed`; MCP tools
  `organizations.get_settings`, `organizations.set_setting`). Three settings to start:
  `organizations.timezone` (IANA, default `UTC`), `organizations.currency` (ISO 4217) and
  `organizations.language` (`en`, `vi`; default `en`). For module authors: `Module::org_settings`
  declares more, `OrgDirectory::setting` reads the value in force.

- `auth`: `GET /api/v1/auth/users` takes `status` (`active`, `disabled`) and `include=roles` (each user's roles in
  the same answer); every user carries `has_password`, `mfa_enabled` and `last_sign_in_at`. `GET /api/v1/auth/me`
  gives `has_password` and `pending_email` (an email change waiting for its link, with expiry);
  `DELETE /api/v1/auth/me/email` cancels that change. New event `auth.email_change_cancelled`. Users are an object
  type `auth.user` of the object directory (their display name), for other modules.
- `auth`: each session gives `sign_in_method` and an approximate `country` (ISO code from a trusted
  proxy header, new setting `AUTOXIDE_AUTH_COUNTRY_HEADER`; the IP is never kept); each passkey
  gives `aaguid` and `authenticator` (e.g. `Windows Hello`); `GET` and `DELETE
  /api/v1/auth/all-api-keys…` let holders of the new permission `auth.api_keys.manage` see and
  revoke every user's keys; creating an API key accepts `totp_code` or a passkey (`passkey_ceremony_id`,
  `passkey_credential`) instead of `current_password`.
- `GET /api/v1/kernel/client-config` (no sign-in): the settings an interface needs, by module —
  `kernel` (public address, version), `content` (languages, post path prefix, embed hosts),
  `media` (upload limit and types, alt languages), `menus` (languages), `mail` (sender, whether
  mail is really sent). For module authors: `Module::client_config` with `ClientSection`.
- `comments`: comments in the moderation list and when read carry `target_title` and `target_url`
  (from the module that owns the target, when public); `GET /api/v1/comments/targets` lists the
  targets with comments, their counts, title and path, filtered by kind, state or pending.
- `newsletter`: `GET /api/v1/newsletter/settings` (the settings in use and what is still missing
  to send); `GET /api/v1/newsletter/campaigns/{id}/preview` (the mail as sent, with footer);
  campaign `progress` gives `bounced` and `unsubscribed`; subscribers filter by `blocked`.
- `forms`: forms carry `submissions` (counts by status) in the list and when read; each answer to
  a choice field carries `choices`, the chosen options with their labels in the form version it was
  sent with; `value` of an answer is typed in the contract (`string | number | string[] | boolean`).
- `media`: a `decorative` flag on items (an image whose empty alt text is on purpose);
  `GET /api/v1/media` filters by `alt_missing` and takes `include=uploader` (`uploaded_by_name`);
  `GET /api/v1/media/summary` gives the totals of the library; folders carry `item_count`.
- `content`: `GET /api/v1/content/entries` filters by `review_requested`, `scheduled`, `created_by` (`me` for the
  caller), `ai_generated` and `missing_locale`; each entry carries `published_at`, `path` (of the public version)
  and `version` (the `ETag` value). Categories, tags and authors carry `entry_count`; categories and authors take
  `q` (accents ignored). `GET /api/v1/content/schedules` lists the schedules of every entry; a schedule takes
  `ai_reviewed`. SEO check messages follow `Accept-Language`; a preview gives the addresses of its public images.
- `audit`: `include=actor` adds `actor_name`, the display name of who made each change.
- `webhooks`: each endpoint carries `last_delivery` (status, HTTP status, time) in the list and when read;
  `status` (`active`, `disabled`) filters the list.
- `GET /api/v1/me/permissions`: the caller's own permissions with description and risk, for anyone signed in
  (e.g. to pick the permissions of a new API key without `auth.roles.read`).
- `GET /api/v1/auth/permissions` gives the `risk` of each permission. Permission descriptions (there, in
  `GET /api/v1/kernel/modules`) and event descriptions (`GET /api/v1/webhooks/events`) follow `Accept-Language`.
- Problem responses may carry `reason`: a refused link token (`auth.invalid_verification_token`,
  `auth.invalid_reset_token`, `auth.invalid_email_change_report_token`) says `expired`, `used` or `unknown`.
- `menus`: `POST /api/v1/menus` answers with an `ETag`; an item sent to `PUT /api/v1/menus/{id}` with the `id` it had
  keeps that id; the menu list gives `item_count` and `updated_by`.
- The text of each field problem (`errors[].detail` of a `422` Problem, and `errors` of an MCP tool error) follows
  `Accept-Language` like `detail` already did. For module authors: `FieldError::new` takes an English template with
  `{name}` placeholders filled by `.with_param(name, value)`; its translation is keyed by the template
  (`"field:<template>"` in `locales/vi.json`), and `cargo xtask check` refuses a message built with `format!` or one
  without a translation.
- Foundations for serving many customers (tenants) from one installation: the control-plane tables
  `kernel_tenants`, `kernel_placements` and `kernel_tenant_domains` (the existing data belongs to the default tenant),
  and the settings `AUTOXIDE_TENANCY_*`. The default mode `single` changes nothing; `multi` is refused until every
  module keeps its data per tenant.
- Tenant management for platform staff (people of the default tenant): `GET /api/v1/kernel/tenant` (the caller's
  tenant, any signed-in user), `GET`, `POST /api/v1/kernel/tenants`, `GET`, `PATCH /api/v1/kernel/tenants/{id}`
  (rename, suspend, resume; `If-Match`), `GET /api/v1/kernel/placements` (connection URLs are never shown); MCP tools
  `kernel.current_tenant`, `kernel.list_tenants`, `kernel.get_tenant`; CLI `autoxide tenant create|list|show|suspend|
  resume|provision`. New permissions `kernel.tenants.read`, `kernel.tenants.manage`, `kernel.placements.read`, new
  events `kernel.tenant_created`, `kernel.tenant_updated`. Creating a tenant is refused in the `single` mode.
- Placements — the databases that keep tenants' data: `autoxide placement add <name> --url …` (the URL is checked
  by connecting, then stored encrypted; `--url -` reads it from standard input), `autoxide placement list`,
  `autoxide placement check`. `autoxide migrate up --all` / `status --all` run the main database, then every
  placement by name, and can be run again after a failure. While a placement has migrations to apply, only the
  tenants on it answer `503` (`tenant_maintenance`) and its jobs wait; `serve` checks the placements every minute in
  the multi-tenant mode. New error codes `tenant_placement_taken`, `tenant_placement_behind` (creating a tenant on
  a placement that is not up to date).
- For module authors (testing): `TestApp::builder(…).tenant("a")` (a tenant on the shared database),
  `.tenant_dedicated("b")` (a tenant on a database of its own), `.user_in("a", token, id, permissions)`, then
  `app.tenant("a")` / `app.default_tenant()`; `autoxide_testkit::leak_check(&app, token_of_b, marker, ids)` calls every
  `GET` endpoint and every read-only MCP tool as a user of another tenant and lists what shows data of the first.
- `notes` (the example module) keeps its notes per tenant: the same title may exist in two tenants, a note of one
  tenant is "not found" in another; existing notes belong to the default tenant.
- For module authors: `Module::seed_tenant` gives the data a new tenant starts with (roles, counters…); it must be
  safe to run again, because `autoxide tenant provision` repeats a creation that stopped half-way.

- `forms`: large CSV exports in the background. `POST /api/v1/forms/{id}/submissions/exports` answers at once;
  `GET /api/v1/forms/exports/{export_id}` gives the state and, once ready, a signed download link that needs no
  sign-in and expires (`AUTOXIDE_FORMS_EXPORT_LINK_MINUTES`). The file has the same content as the existing
  export. It is kept `AUTOXIDE_FORMS_EXPORT_KEEP_HOURS`, and deleted with the submissions of an address or with
  the form. New event `forms.submissions_exported`.
- `auth`: when an account's email changes, the old address gets a mail saying so, with a token (valid 7 days)
  to report a change the owner did not make. `POST /api/v1/auth/email-change/report` signs the account out
  everywhere, removes its password, passkeys, API keys and two-step sign-in, gives the old address back when it is
  free, and sends a password-reset mail there. New setting `AUTOXIDE_AUTH_EMAIL_CHANGE_REPORT_URL`, new event
  `auth.email_change_reported`.
- `auth`: administrators with the new permission `auth.passkeys.manage` see and remove the passkeys of other
  users (`GET`, `DELETE /api/v1/auth/users/{id}/passkeys`, `DELETE …/passkeys/{passkey_id}`); the event
  `auth.passkey_removed` then records `by_administrator`. `autoxide user remove-passkeys --email …` does the same
  from the server for an only administrator who lost their devices.
- `comments`: comments may be written in a small part of Markdown (`format: markdown`: bold, italics, links,
  quotes, code), rendered to safe HTML from a fixed list of tags (raw HTML shows as text, images as their text,
  only `http(s)` links). Plain text stays the default and old comments show as before; Markdown links count
  towards the link limit. New setting `AUTOXIDE_COMMENTS_MARKDOWN` (on), `markdown` in the public settings,
  `format` in every comment.
- For module authors: `autoxide_kernel::tenancy::{TenantScoped, ScopeExt}` — an entity of a tenant-level table
  implements `TenantScoped` (one line naming its `tenant_id` column) and every query of the service adds
  `.scoped(&tenant)` (`Select`, `SelectTwo`, `SelectTwoMany`, `UpdateMany`, `DeleteMany`, and validated
  `update` / `delete` of one row). `Module::control_plane_tables` declares the few tables shared by the whole
  platform. testkit: `schema_tenancy_violations` checks a migrated database (every other table has
  `tenant_id` NOT NULL without a default; unique keys and indexes start with it, except keys made only of UUIDs
  and sweep indexes named `…_sweep_idx`); `cargo xtask check` refuses an entity without `tenant_id`.
- Settings per tenant: `GET /api/v1/kernel/settings`, `PUT` and `DELETE /api/v1/kernel/settings/{name}` (new
  permission `kernel.settings.manage`) and the MCP tool `kernel.list_settings`. Modules declare what they take
  (`Module::tenant_settings`) and read it with `autoxide_kernel::tenancy::TenantSettings`; unset settings fall back
  to the server-wide configuration. Secret values are stored encrypted and never returned, logged or put in events
  (new event `kernel.setting_changed` carries the name only). The kernel declares `kernel.public_url`.
- Secrets the server must read back are stored encrypted (AES-256-GCM) with a key derived from
  `AUTOXIDE_SECRET_KEY`: `autoxide_kernel::secret::Sealer` (`SecretKey::sealer`). Rotating the key: new value in
  `AUTOXIDE_SECRET_KEY`, old one in the new setting `AUTOXIDE_SECRET_KEY_PREVIOUS`, then the new command
  `autoxide secrets reseal`. `autoxide doctor` and the startup log say plainly that a backup holds the key when
  `AUTOXIDE_SECRET_KEY` is unset.
- For module authors: data upgrades (`Module::upgrades`, `autoxide_kernel::migration::DataUpgrade`) — a change
  of stored data that needs the configuration, such as encrypting old secrets. Named `u0001_…`, recorded with the
  migrations of the module, run by `autoxide migrate up` right after the migration they name; `serve` refuses to
  start while one is pending.
- For module authors: `autoxide_kernel::storage::TenantStorage` keeps one tenant's files under its own prefix
  (none for the default tenant, so existing files stay where they are; `tenants/<id>/` for others) and refuses
  keys that climb out of it; `SecretKey::derive_for(tenant, purpose)` gives a signing key per tenant (the default
  tenant keeps the key `derive` gives).
- Several tenants in one installation: `AUTOXIDE_TENANCY_MODE=multi` (needs `AUTOXIDE_SECRET_KEY`). The default
  `single` mode needs nothing new and runs no extra query per request. A request reaches a tenant by its credential,
  by a verified domain, or (before sign-in, and for platform staff with `kernel.tenants.operate`) by the
  `Autoxide-Tenant` header. `cargo xtask new-module` generates a module that keeps its data per tenant.
- Custom domains of tenants: `GET`, `POST /api/v1/kernel/domains`, `PATCH`, `DELETE /api/v1/kernel/domains/{id}`,
  `POST /api/v1/kernel/domains/{id}/verify` (permission `kernel.domains.manage`; MCP tools `kernel.list_domains`,
  `kernel.add_domain`, `kernel.update_domain`, `kernel.verify_domain`). A domain is verified by a DNS TXT record,
  checked again every day, and may belong to one node of the organization tree. `GET
  /api/v1/kernel/domains/allowed?domain=…` answers a TLS proxy (Caddy `on_demand_tls`) whether to request a
  certificate. New events `kernel.domain_added`, `kernel.domain_verified`, `kernel.domain_updated`,
  `kernel.domain_failed`, `kernel.domain_revoked`. See `docs/DEPLOY.md`.
- Moving a tenant between databases (`shared` ↔ `dedicated`, SQLite and PostgreSQL in either direction):
  `autoxide tenant move <tenant> --to <placement>` (`--dry-run` first, `--keep-source`, `--abort`),
  `autoxide tenant purge-copy`, and `POST /api/v1/kernel/tenants/{id}/move` (a dry run unless confirmed) with
  `GET /api/v1/kernel/tenants/{id}/moves/{move_id}` (permission `kernel.tenants.move`; MCP tools
  `kernel.move_tenant`, `kernel.get_tenant_move`). The tenant answers `503 tenant_maintenance` while it moves; a
  move that stopped half-way resumes. New event `kernel.tenant_moved`.
- A placement can keep the files of its tenants in its own storage: `autoxide placement storage <name> --dir …`
  or `--s3-bucket …` (stored encrypted), `--clear` to go back to the shared storage.
- `autoxide backup` in the `multi` mode says which placements it does not copy.
- `scripts/loadtest.sh` measures the multi-tenant mode too: `LOADTEST_TENANCY=multi` starts the server with 100
  tenants on the main database and 10 tenants with SQLite databases of their own, then measures reads, lists and
  writes of a user of each kind. Results before and after tenancy are in `docs/BENCHMARKS.md`.
- Module guide (`docs/MODULE_GUIDE.md`): a section on tenants — how to classify tables, filter every query with
  `.scoped`, seed a new tenant, read per-tenant settings and write the leak test.
- Organization tree of each tenant (new module `organizations`): unit types the tenant names itself
  (`GET`, `POST /api/v1/organizations/unit-types`, `PUT`, `DELETE /api/v1/organizations/unit-types/{code}`) and units
  under a root that has the id of the tenant (`GET`, `POST /api/v1/organizations/units`, `GET`, `PATCH
  /api/v1/organizations/units/{id}`, `GET …/{id}/ancestors`, `POST …/{id}/move`, `POST …/{id}/status`). A unit is
  `pending`, `active`, `suspended` or `archived`; while a unit is not active, nothing can be written to it or to any
  unit below it. The tree is at most `AUTOXIDE_ORGANIZATIONS_MAX_DEPTH` levels deep (default 8). New permissions
  `organizations.units.read`, `organizations.units.write`, `organizations.units.manage` (scoped) and
  `organizations.types.manage`; MCP tools `organizations.list_units`, `get_unit`, `create_unit`, `update_unit`,
  `move_unit`, `change_unit_status`; events `organizations.unit_created`, `unit_updated`, `unit_moved`,
  `unit_status_changed`, `unit_type_changed`. Other modules read units through `autoxide_organizations::api::OrgDirectory`.
- For module authors: permissions with a depth. `Permission::scoped()` marks a permission on data that belongs to a
  unit; a role grants it with a scope `own`, `unit`, `subtree` or `tenant` (`autoxide_kernel::access::Scope`).
  `Principal::scope_condition(&permission, org_column, owner_column)` limits a list, `require_at` checks one record
  and `require_write_at` also refuses a unit that is not active (`org_frozen`). `Principal::with_grants`,
  `with_fence` (an API key bound to a unit), `customer` (an account without permissions), `realm`, `access`. The
  structure of the tree is in the kernel: `autoxide_kernel::tenancy::{OrgTree, nearest, root_of}`. New error codes
  `org_out_of_scope`, `org_frozen`, `org_not_found`, `org_cycle`, `org_depth_exceeded`, `org_root_immutable`. Testkit:
  `TestApp::builder(…).member(token, user, org, &[(permission, scope)])`.
- `auth`: people work in organization units. `GET`, `PUT /api/v1/auth/users/{id}/memberships` (the units a user works
  in and the roles there), `GET /api/v1/auth/memberships` (filter by `org_id`, `role_id`, `user_id`; `inherited=true`
  also counts memberships on the units above), `GET /api/v1/auth/me/memberships`; MCP tools `auth.list_memberships`,
  `auth.set_memberships`; event `auth.memberships_changed`. Roles take `grants: [{permission, scope}]` next to
  `permissions` (scope `own`, `unit`, `subtree` or `tenant`) and return both; `GET /api/v1/auth/permissions` gives
  `scoped`. An API key can be bound to a unit (`org_id`): it then acts only on that unit and the units below it.
  Existing roles, role assignments and keys keep their meaning (the whole tenant); `PUT /users/{id}/roles` sets the
  roles at the root unit.
- Content, media, forms and menus per organization unit and website. Entries, media items and menus belong to a unit
  (`org_id` when creating; existing data belongs to the root), forms may (`null`: the whole tenant). Their permissions
  follow the scope of the role; data outside the scope answers 404. Admin lists filter by `owner_org` (and entries by
  `site`). Public endpoints (`/api/v1/content/public/resolve`, `/posts`, `/sitemap`, `/feed`,
  `/api/v1/menus/public/{key}`) serve the website of the request: a domain bound to a unit, or `?site=<unit id>`;
  a website shows the content of its unit and of the units above it, and the menu of the nearest website that has one.
  New error codes `site_not_found`, `invalid_site`. For module authors: `autoxide_kernel::tenancy::{Site, SiteQuery}`,
  `Principal::home_org`, `OrgTree::ensure_writable_unlocked`.
- For module authors (testkit): `branch_leak_check(&app, token, marker, ids)` — the leak test between two sibling
  units of one tenant: a person of one branch calls every `GET` and read-only MCP tool and must see nothing of the
  other. Module guide: a section "Data of organization units" (`org_id`, `.scoped()`, `scope_condition`,
  `require_write_at`, inherited settings, the branch leak test).
- For module authors (testkit): `MemoryStorage`, an in-memory `dyn Storage` with `fail_writes` to test storage
  errors.
- Per-module contracts for AI agents: `GET /api/v1/openapi/{module}.json` serves the OpenAPI document of one module (only
  its endpoints and the schemas they use, with the same conventions; `404 openapi_module_not_found` for an unknown
  module), and `/mcp/<module>` is an MCP endpoint with only that module's tools, resources and prompts (same
  authentication and permissions as `/mcp`). `/llms.txt` links both under each module and names its tools. For module
  authors: `TestApp::mcp_at(token, path)` in the testkit.
- For contributors: an index of decisions by topic, `docs/decisions/INDEX.md`, generated by `cargo xtask decisions`; new
  decisions are one file each, `docs/decisions/D-<YYYYMMDD>-<short-name>.md`, so parallel branches never pick the same
  number. `cargo xtask check` flags a stale index, duplicate or malformed decision IDs, references to decisions that do
  not exist, and `.rs` files over 1200 lines (warns over 800; older long files are listed and must not grow).
- Module `catalog`: products (`catalog.product`) and categories (`catalog.category`) in the object
  directory — product Q&A through `comments` with a `seller` badge and lifecycle events, website menus
  with category children by display order.
- Module `catalog`: image alternative texts by language (`PUT /api/v1/catalog/products/{id}/media/{media_id}/alts/{locale}`)
  and attribute values per variant with translations (`PUT /api/v1/catalog/variants/{id}/attributes`), shown on
  the public product page.
- Module `catalog`: best sellers and ratings now come from module `orders` (completed orders over a
  rolling 90 days, review totals), so `sort=best_selling` / `sort=rating` and `min_rating` work on
  public product lists.
- Module `catalog`: `GET /api/v1/catalog/public/products/{id}/similar` (AI embeddings, or the same
  categories when embeddings are off) and `GET /api/v1/catalog/public/products/{id}/frequently-bought-together`.
- Module `catalog`: CSV import (`POST /api/v1/catalog/imports`) and export (`POST /api/v1/catalog/exports`)
  run as background jobs, with errors by row, re-import by SKU without duplicates and protection
  against CSV formula injection; MCP tools `catalog.start_import` and `catalog.import_status`.
- Module `catalog`: AI drafts of product descriptions and SEO texts (`POST /api/v1/catalog/products/{id}/suggestions`,
  then `apply` or `discard`); applying marks the product `ai_assisted`. MCP tool `catalog.suggest_copy`.
- Module `catalog`: event `catalog.display_price_changed` when a product's public price changes.
- Kernel: modules can run a synchronous step when a tenant split or merge switches over
  (`Relocation::on_switch`, trait `tenancy::SwitchHook`). It runs in the same transaction that opens the new
  tenant; if it fails, the new tenant stays closed and the relocation can be run again.
- Website search suggestions (`GET /api/v1/catalog/public/search/suggest`) now also include published posts and pages (`content.entry`) and public stores (`organizations.store`), ranked with exact-accent matches first.
- A new sandbox starts with a copy of its tenant's configuration: settings that are not secret,
  roles, pages (published ones stay published) and the notification templates in use. Users,
  buyers, orders, documents, files and secrets are never copied.
- `POST /api/v1/kernel/sandboxes/{id}/promote` (MCP `kernel.promote_sandbox`) brings records tried
  in a sandbox back to the real tenant as drafts — never published, never overwriting what is live;
  `GET /api/v1/kernel/sandboxes/promotable` lists the kinds (`content.page` for now). Modules take
  part through the new `Module::sandbox_copy` and `Module::promotable` hooks.
- Guide [Trying changes in a sandbox](docs/guides/sandbox.md) (also in Vietnamese), and a section on
  sandboxes in the module guide: simulated partners, `Module::sandbox_copy` and `Module::promotable`.
- Sandboxes are isolated: every partner contract (payments, payouts, bank feeds, SMS, Zalo, push,
  e-invoices, identity checks, mail) is wrapped by the kernel, so a sandbox always gets simulated
  results (`SANDBOX-…` references) and never reaches a real partner. Mail only reaches staff who
  may enter the sandbox, webhooks only URLs listed in `kernel.sandbox.webhook_urls` (otherwise the
  delivery is `sandboxed`), and everything held back is listed at
  `GET /api/v1/kernel/sandbox/messages` and the MCP tool `kernel.list_sandbox_messages`.
- A sandbox uses the plan of its real tenant, shows a "test copy" label instead of the ministry
  badge, has an empty public sitemap, and shipping in it always uses the simulated carrier.
- AVIF copies of images (step 39): with `AUTOXIDE_MEDIA_AVIF=true` (off by default) a background job makes an AVIF
  copy of every smaller copy of an image, about a third lighter than the WebP copy at the same quality. Each variant
  gains `avif_url` and `avif_size` (`null` until made); `…/content?…&w=…&format=avif` serves it, falling back to the
  WebP copy until then. `autoxide task media.refresh_variants` queues copies for older images.
- Caching by a CDN (step 39): public reads of a website now say `public, max-age=0, s-maxage=60,
  stale-while-revalidate=300` with an `ETag` and `Vary: Accept-Language, Accept-Encoding`, so a CDN keeps them for
  `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` (default 60; `0` to always ask again). A request with `Authorization` or a
  cookie never gets a `public` response. `docs/DEPLOY.md` explains how to set up the CDN.
- Response compression (step 39): JSON and text responses of 1 KiB or more are compressed with brotli or gzip
  when the client accepts it (a page of 20 posts goes from 136 KB to about 26 KB). Images and other files are never
  compressed again. `AUTOXIDE_HTTP_COMPRESSION=false` turns it off when a reverse proxy or CDN already compresses.
- Looking into one tenant (step 39): request log lines and the spans of background jobs, event deliveries and
  MCP tools carry `tenant_id` (also as a trace attribute with OpenTelemetry). Metrics still have no tenant label.
  `docs/DEPLOY.md` (Monitoring) shows how to filter by it.
- `catalog` (step 41): richer public product cards — option summary (`variant_summary`), brand (the
  attribute with code `brand`) and price per base unit from a variant's new net content
  (`net_quantity` + `net_unit`); product pages give each variant its own `path`, `unit_price`,
  `price_valid_until` and `regular_price` (the price just before a temporary reduction) for
  structured data.
- `catalog` (step 41): `autoxide_catalog::api::CatalogExtensions::set_listing_gate` lets a module
  (the marketplace) refuse to put a product on sale; the status change then answers 422
  `catalog.listing_denied` with the module's reason.
- `catalog` (step 41): search suggestions as the shopper types at
  `GET /api/v1/catalog/public/search/suggest`, gathered from every module through the new kernel trait
  `autoxide_kernel::suggest::SuggestSource` (exact Vietnamese accents first); per-tenant search synonyms
  (`GET` / `PUT /api/v1/catalog/synonyms`); filter counts per attribute value and per seller at
  `GET /api/v1/catalog/public/products/facets`.
- Module `inventory`: listens to `orders.preorder_cancelled` and releases only the cancelled pre-order lines of an
  order that stays open — the reserved stock and the pre-order places come back once, even when the event is delivered
  again.
- Module `inventory`: public availability `GET /api/v1/inventory/public/availability?variant_ids&store_id` — `in_stock`,
  `low` (with the quantity, only below `AUTOXIDE_INVENTORY_PUBLIC_LOW_THRESHOLD`), `out` or `preorder` per variant and
  store, never a large number; `ETag` and a 5-second cache. `Inventory::in_stock_at` uses the same rule (warehouse
  sources, bundles).
- Module `inventory`: back-in-stock alerts per store — `POST /api/v1/inventory/public/restock-alerts` (separate
  consent, anti-spam, two-step confirmation through `AUTOXIDE_INVENTORY_RESTOCK_CONFIRM_URL`; signed-in buyers alerted
  on their account), one message per restock wave through `notifications`, stop link in every message;
  `Inventory::restock_alerts_of` answers.
- `GET /api/v1/promotions/public/promotions/for-product/{product_id}`: public coupons that lower the price of a product variant, with the price with the coupon and the real uses left.
- `cargo bench -p autoxide-promotions`: benchmark of cart evaluation (50 lines, 500 running promotions); numbers in `docs/BENCHMARKS.md`.
- Flash sale reminders: `POST`/`DELETE /api/v1/promotions/public/promotions/{id}/reminders` record a consent to one reminder, sent through notifications ten minutes before the start (job `promotions.send_reminders`).
- `GET /api/v1/promotions/{id}/notice-export?format=json|csv` and MCP tool `promotions.export_notice`: data of a promotion notice for each authority (required or not, last day to submit, legal basis, what was recorded).
- Sellers join platform flash sales: `POST`/`GET /api/v1/promotions/promotions/{id}/participations`, approve or reject by the platform; approved products join the sale and their discount is paid by the seller.
- Promotion planning endpoints: `POST /api/v1/promotions/promotions/{id}/simulate` (MCP tool `promotions.simulate`), `GET …/{id}/conflicts`, `GET …/calendar` and `GET …/{id}/stats`.
- Resource type `promotions.promotion` (website menus can link to a running public promotion, path `/promotions/<id>`).
- `GET /api/v1/promotions/public/promotions/flash-sales`: public flash sales running now or starting within a day, with sale prices and the real units left.
- `GET /api/v1/promotions/public/promotions`: running public promotions of a website, with their conditions, the notices recorded with the authorities and the legal discount limit in force.
- `shipping`: automatic answers for `support` about where a parcel is (intent `shipping.tracking`), only for the owner of the order (buyer account or verified phone number); read permission `shipping.cod.read` for COD statements and discrepancies.
- Module `orders`: buyer side of returns — `POST /me/orders/{id}/returns/preview` shows the refund (with discounts taken
  back), the ways to send items back (`pickup`, `drop_off`, `in_store`) and their fee, when the refund should arrive and
  the deadline, without saving anything; photos must be uploaded by the buyer and are required for the reasons in the
  new setting `orders.return_photo_reasons`; approving a `pickup` return asks the shipping module for a carrier pickup
  (`orders.return_pickup_requested`).
- Module `orders` (step 45): checkout (`POST /checkout`, `Idempotency-Key` required, same key → same order even
  days later) holds stock and promotion uses per order, numbers orders without gaps (`<year>-000001`), takes payment
  through the ledger (payment partner or VietQR to the seller's account, `payment_actions[]`) or on delivery,
  confirms on `ledger.payment_succeeded`, cancels unpaid orders at the ledger's payment deadline and refunds late
  payments; public payment status for the QR screen (`GET /public/payments/{token}`); `GET /me/orders`,
  `GET /` and `GET /{id}` for staff.
- Module `orders`: electronic invoices for orders through `invoices`, at the time the shop's policy
  says (`orders.invoice_timing`, by default on delivery) or on request with company details; an
  adjustment invoice after a return; buyers list and print their documents (also with an
  `Order-Token`); order confirmation and status messages through `notifications`.
- Module `orders`: point of sale for chains — cash register shifts (one open shift per register),
  sales at the counter that take stock from the store only, cash with change, card terminal and
  VietQR, the same `reference` returning the same sale, a cash register invoice; closing a shift
  books the cash difference with a listed reason, and a difference above the threshold waits for
  another person's approval.
- Module `invoices`: `NewDocument::booked_by_source` (the source module already booked the
  revenue, issuing books nothing) and `Invoices::adjust` for adjustment invoices from other modules.
- Module `orders`: guests look an order up by its number and phone number, confirm a one-time SMS
  code and get an `Order-Token` that opens that one order (phone, name and address masked); with it
  they cancel under the shop's policy, change the delivery address with a second code before the
  goods leave, or open a support ticket. Signed-in buyers attach their guest orders with
  `POST /me/orders/claim` and open support tickets from their orders.
- Module `orders`: answers "what is the status of my order?" for automatic support replies, only to
  the order's owner.
- Kernel: `SecretKey::phone_key` and `SecretKey::email_key` give a per-tenant keyed hash of a phone
  number or email, to match buyers without storing or comparing raw contact data across tenants.
- Module `orders`: order lifecycle — staff moves orders with `If-Match` (`POST /{id}/transitions`), buyers cancel
  their own orders up to the shop's policy (`POST /me/orders/{id}/cancel`), cancelled paid orders are refunded through
  the ledger, `POST /{id}/shipments` asks the shipping module for a shipment (cash to collect included), carrier events
  move orders to shipping / delivered / delivery failed, revenue is posted to the ledger on delivery, orders complete
  when the return window ends unless held (`OrderHolds`), shops can be given hours to accept orders; per-unit
  settings `orders.buyer_cancel_until`, `orders.acceptance_hours`, `orders.return_window_days`,
  `orders.cod_enabled`; `POST /{id}/payment-link`; MCP tools `orders.list_orders`, `orders.get_order`,
  `orders.transition_order`, `orders.request_shipment`.
- Module `orders`: collecting in store and pre-orders — `POST /{id}/pickup/ready` gives the buyer a 6-digit pickup code
  and holds the items for the pickup method's hold days; `POST /{id}/pickup/handover` with the code or the proxy given
  when ordering (`contact.proxy_name`, `contact.proxy_phone`); a reminder 24 hours before the hold ends, then
  `orders.pickup_expired_action` (`cancel_refund` by default, or `keep_waiting`). Checkout requires
  `accept_preorder_terms` when the cart has pre-order items; orders mixing in-stock and pre-order items ship in two
  deliveries (cash on delivery collected per delivery); a later pre-order date notifies the buyer and allows free
  cancellation; a pre-order variant switched off cancels and refunds the items not yet arrived. Order lists filter
  `pickup_org_id` and `pickup_status`; `orders.nothing_to_ship` when nothing is ready.
- Module `orders`: partial advance payment for pre-orders (`orders.preorder_advance` setting) —
  carts show what is paid now and later, buyers paying online pay the items in stock plus the
  advance when ordering, are asked for the balance once the items are ready
  (`POST /me/orders/{id}/payments`), pre-ordered items ship only once paid, overdue balances
  cancel the pre-ordered items, and a buyer cancelling after the cut-off may have part of the
  advance kept as published. It is an advance payment, not a deposit.
- Module `orders`: returns and refunds — buyers ask to return items of a delivered order inside the shop's return window
  with an allowed reason (`POST /me/orders/{id}/returns`, setting `orders.allowed_return_reasons`); staff (`orders.read` to read) approve,
  reject, receive (restocked or damaged, sent to inventory), refund and close returns (`/returns`,
  `POST /returns/{id}/transitions`); refunds are proportional to what was paid, add the shipping fee when the seller is
  at fault, take back order discounts or gift values per the promotion snapshot, and never exceed what was paid, even
  when sent concurrently; `POST /{id}/refunds` and `GET /{id}/refunds`; refunds go through the payment partner or are
  recorded as paid by the shop, with reversing ledger entries; MCP tools `orders.refund_order`, `orders.list_returns`,
  `orders.decide_return`.
- Module `orders`: product reviews by buyers who received the item (one per order line, published at
  once, editable for 30 days), public list with star and photo filters and a "helpful" sort, star
  counts, "helpful" votes (one per person, not for your own review nor by the shop's moderators),
  hiding only with a listed reason (the author is told), shop replies, AI summary drafts that are
  public only once staff approve them, and a `verified_buyer` badge on product questions.
- Module `orders`: cash-on-delivery protection — delivery results per buyer kept as a per-tenant
  keyed hash of the phone number, rules with effective dates that require paying in advance for
  risky buyers or large orders, and time-limited block lists with listed reasons.
- Module `orders`: sales report by shop, channel, product, day or month within your scope, and order
  export through the shared list export.
- Module `orders`: warranties opened when an order is delivered — per serial number recorded while
  preparing the order, or per order line — looked up by serial or buyer phone, listed for the buyer,
  and warranty claims with a claim number, a due date and a handling status (MCP tools
  `lookup_warranty`, `update_warranty_claim`).
- Module `orders`: installment payments through a licensed partner chosen at checkout
  (`payment_method: installment` with `{partner, months}`).
- Module `orders`: shop-defined fields buyers fill in at checkout (`custom_fields`, custom field
  target `orders.order`), shown on the order and available to confirmation messages.
- Module `orders`: orders show `buyer_cancel_until`, `buyer_can_cancel` and `return_until`; carts
  list the usable `payment_methods`; review statistics count reviews per variant.
- `auth`: the tenant setting `auth.api_keys.require_approval` makes new API keys wait (`status: pending`, requests
  get 401 `auth.api_key_pending`) until someone with the new permission `auth.api_keys.approve` approves them with
  `POST /api/v1/auth/all-api-keys/{id}/approve`; keys made by approvers work at once, rotated keys keep their state.
  `GET /api/v1/auth/all-api-keys` filters by `status` and is open to approvers for pending keys. Keys show `status`,
  `approved_by` and `approved_at`.
- `auth`: guardrails for child tenants. A tenant above another sets the most permissions it can use
  (`PUT /api/v1/auth/guardrails/{tenant_id}`, permission `auth.guardrails.manage`); no role there or in tenants below
  it, not even administrators or people entering by delegation, gets more, and refusals carry
  `reason: outside_guardrail`. Guardrails from several tenants above all apply. `GET /api/v1/auth/guardrails` lists
  the ones a tenant set, `GET /api/v1/auth/guardrails/applied` the ones limiting it.
- Sensitive actions (permissions with `risk` `destructive` or `money`) need a sign-in or a
  confirmation from the last `AUTOXIDE_AUTH_STEP_UP_MINUTES` minutes (15 by default). Otherwise the answer is 401
  `step_up_required` with an RFC 9470 `WWW-Authenticate` challenge; `POST /api/v1/auth/me/reauth` now also returns a
  fresh `access_token` to retry with. On by default; a tenant turns it off with the setting `auth.step_up`. API keys
  are not asked.
- Module `content`: display placements and banners for storefronts (step 55, D-236). A placement
  (`/api/v1/content/placements`, `content.manage`) says how the website draws it (`single`,
  `carousel`, `grid`, `stack`, `strip`, `popup`), which banners and picture sizes it takes, on which
  devices and kinds of pages; new tenants get a standard set (`POST /placements/presets` adds it to
  existing ones). Banners (`/api/v1/content/banners`, new permission `content.banners` per
  organization unit) have a time window, a fixed order (`PUT /placements/{key}/order` with
  `If-Match`), links to an address or to any object of the object directory, and can be limited to
  some pages. `GET /api/v1/content/public/placements?keys=` reads every placement of a page in one
  call, with `max-age` up to the next banner start or end. Banners linking to a promotion are
  archived when it ends. MCP tools `content.list_banners`, `content.save_banner` (drafts only),
  `content.order_placement`.
- Module `catalog`: product collections (step 55). `/api/v1/catalog/collections` (new permission
  `catalog.collections.manage`) keeps manual collections (chosen products in order) and rule
  collections (categories, attributes, price range, new products, on promotion; at most 10
  conditions), sorted by chosen order, newest, price or best sellers, with texts and SEO per
  language. `GET /api/v1/catalog/public/collections/{slug}` shows a collection page with the same
  product cards as the product list. Collections are in the object directory
  (`catalog.collection`) for banners and menus. MCP tools `catalog.list_collections` and
  `catalog.save_collection` (drafts only).
- Module `organizations`: public store information for websites (step 55).
  `GET /api/v1/organizations/public/storefront` returns the brand (name, logo, site icon, phone,
  email, social profiles) inherited down the organization tree, the unit's public location profile,
  its time zone and whether it is open now. The brand is managed with the new unit settings
  `organizations.brand_name`, `organizations.brand_logo`, `organizations.brand_icon`,
  `organizations.contact_phone`, `organizations.contact_email` and `organizations.social_links`.
- Module `catalog`: product collections carry `ai_assisted` (texts written with an AI's suggestion); MCP
  tool `catalog.save_collection` sets it by default and the public collection page returns it, so the
  website can show an AI label.
- Guide [`docs/guides/storefront.md`](docs/guides/storefront.md) (+ Vietnamese): building a shop's home page
  from placements, banners, collections and store information.
- New module `conversations` (`/api/v1/conversations`): customers chat with a shop or a marketplace
  store about a product or an order. Messages are append-only, resending with the same `client_id`
  never duplicates, and authors may recall a message within 2 minutes. Staff share an inbox with
  unread counts, assignment, read cursors, AI drafts, hand-over to a support ticket, blocking and
  reports of abuse. Simple questions get automatic answers through support's approved answers;
  people offline get one batched notice. Conversations are deleted
  `AUTOXIDE_CONVERSATIONS_RETENTION_DAYS` after the last message; deleting an account erases the
  customer's own messages. MCP tools: `conversations.list_threads`, `get_thread`, `reply`,
  `suggest_reply`.
- Event streams: an event can also reach the users it names (`stream_audience` in the module
  catalog), so customers receive chat events on `GET /api/v1/kernel/events/stream` without any
  permission.
- Calls in customer chat (module `conversations`): a shop sets up a phone line per unit
  (`PUT /voice/lines/{org_id}`); customers call from the browser or ask to be called back at their
  verified phone number within the shop's call-back hours; open requests show in the work inbox;
  agents call back with the shop's hotline shown; each call ends with one summary line in the
  conversation. Recording is off by default, needs a provider that plays a notice and the
  customer's confirmation, is kept `AUTOXIDE_CONVERSATIONS_RECORDING_RETENTION_DAYS` (90) days and
  can be deleted on request. Phone numbers are never shown in full. MCP tools
  `conversations.list_callbacks`, `conversations.list_calls`.
- Kernel contract `autoxide_kernel::voice::VoiceProvider` for voice provider connectors (with
  `FakeVoiceProvider` in `autoxide-testkit`); sandboxes never reach a real voice provider.
- Guide for app makers, `docs/guides/mobile.md` (Vietnamese: `mobile.vi.md`): picking the Swift,
  Kotlin or Dart SDK, signing in and refreshing tokens, sign-in with Google / Microsoft / GitHub
  from an app (PKCE), push notifications, uploading photos straight to storage, offline sync,
  WebSocket events and live signals, and in-app purchases. Its `curl` examples run as tests.
- Swift, Kotlin and Dart SDKs (step 69), generated from `docs/openapi.json` with pinned standard
  tools: Swift through Apple's swift-openapi-generator (`Package.swift` at the repository root,
  sources in `sdk/swift`), Kotlin and Dart through openapi-generator (`sdk/openapitools.json`). CI
  builds all three; they are not published to package registries.
- In-app purchases (step 69): trait `StorePurchases` in the kernel for App Store and Google Play
  (verify a purchase, receive signed server notifications) with `FakeStorePurchases` in the
  testkit. Module `plans` links store products to plans, takes purchases from the app
  (`POST /api/v1/plans/store/purchases`) and store notifications
  (`POST /api/v1/plans/store/notifications/{store}`): renewals extend the subscription, refunds end
  access at once, the same purchase or notification never grants twice. Apple and Google collect
  the money; real store connectors need the owner's developer accounts.
- Offline sync (step 69): a module declares `Module::sync_resources` and gets a change feed
  (`GET /api/v1/<module>/<path>/changes?cursor=`) with the current record or a deletion mark,
  filtered like its list; an old cursor answers `410 sync_cursor_expired`
  (`AUTOXIDE_SYNC_RETENTION_DAYS`). A stale `If-Match` answers `412` with the current record in
  the problem's `current` and its `ETag`. `POST /api/v1/kernel/sync/batch` runs queued writes one
  by one through their REST endpoints (`GET /api/v1/kernel/sync/resources` lists what syncs).
  Module `notes` is the worked example.
- `GET /api/v1/kernel/events/ws` (step 69): the events of the SSE stream over a WebSocket, with
  the same permissions, resuming and connection limits; the client sends only control messages
  (`subscribe`, `unsubscribe`, `ack`, `join`, `leave`, `typing`, `ping`) — data is still written
  over REST. Credentials are checked again every `AUTOXIDE_EVENTS_WS_RECHECK_SECONDS` (close code
  `4401` when they expired). Modules open live "typing" / "online" signals in their topics with
  `SignalTopics`.

### Changed

- SQLite: the write connection runs `PRAGMA optimize` when it opens and closes, so the query planner has
  statistics for large tables (step 39). Without them a comment thread on a database with a million comments
  scanned most of the table (3.7 s a request); now 0.4 ms for the query. PostgreSQL is unchanged (autovacuum).
- Counting failed attempts (sign-in lockout and other throttles) takes one SQL statement instead of up to four:
  60–75% more attempts per second, except many attempts on one email at once on PostgreSQL, which still queue on
  that email's counter.
- Faster signed-in requests: the user and their permissions are read in one SQL query instead of two on every
  request (access token and API key); `GET /api/v1/auth/me` and the MCP tool `auth.whoami` need three queries in
  all instead of seven, and `GET /api/v1/auth/users` one query per page for the account facts instead of two.
  Responses are unchanged.
- `notes` (the example module) keeps its notes per organization unit: each note has `org_id` (existing notes belong to
  the root unit), `notes.read` and `notes.write` follow the scope of the role (`own`: only your own notes — what they
  meant before; `unit`, `subtree`; `tenant`: every note), and creating a note takes `org_id` (`notes.org_required`
  when you work in several units and give none). A role that grants `notes.read` for the whole tenant now sees every
  note of the tenant: give it with scope `own` to keep personal notes.
- The `detail` of some errors no longer names an endpoint: it says what the user can do (`auth.wrong_password`,
  `auth.password_already_set`, the token errors of `auth`, `media.item_in_trash`…). Which endpoint to call is in the
  description of the response in `docs/openapi.json`. Codes are unchanged.
- For module authors: `Authenticator::authenticate` takes a second argument, the `TenantHint` of the request
  (domain and `Autoxide-Tenant` header). `Principal` carries a tenant (`tenant_id`, `in_tenant`, `operator_from`).
  Handlers may take `tenant: TenantContext` (`autoxide_kernel::tenancy`), and the module start context gives the
  `DatabaseRegistry` (`StartContext::tenancy`).
- For module authors: the kernel's helper tables (`<module>_events`, `_jobs`, `_throttle`, `_tokens`,
  `_antispam_nonces`) carry `tenant_id`; a module adds one migration,
  `tenancy::migration::adopt("…", vec![event::tenant_table("<module>"), job::tenant_table("<module>"), …])`, that
  moves the existing rows to the default tenant. Every call that writes or reads them names the tenant:
  `Outbox::record(conn, &tenant, …)`, `JobQueue::enqueue(conn, &tenant, …)` (and `enqueue_database` for a job of
  the whole database), `OneTimeTokens::{issue, consume, recent, revoke, forget}(conn, &tenant, …)`,
  `Throttle::new(module, limit, window)` without a database and `Throttle::{check, hit, record, refund,
  clear}(&tenant, key)`, `Throttle::purge(&database, before)`, `SpamGuard::check(&tenant, …)` and
  `Checked::claim(conn, &tenant, …)`. `Delivered` and `JobContext` carry the tenant (`Delivered::new(tenant, …)`,
  `JobContext::for_tenant` / `for_database`; `JobContext::tenant` is `None` for a job of the whole database).
  `Claim::claim` takes a `ClaimRequest`. `Modules::worker(concurrency)` and `Modules::dispatcher()` no longer take
  a database: they run on every database of the registry, and the worker shares the free slots fairly between
  the tenants that have jobs due. For tests: `TestDatabase::extra_database`.
- For module authors: every kernel trait that reaches the data of a customer names the tenant:
  `PersonalData::export(&tenant, user_id)`, `ResourceResolver::{resolve, resolve_many, children}(&tenant, …)`,
  `BadgeResolver::badges(&tenant, …)`, `Mailer::send(&tenant, mail)`, `TextModel::generate(&tenant, prompt)`,
  `Embedder::embed(&tenant, …)`, `IdempotencyStore::{begin, complete, abandon}(&tenant, …)`,
  `PostingVerifier::is_verified(&tenant, user_id)`, and the matching `ResourceDirectory`,
  `PersonalDataExport` and `PostingVerification` methods. An MCP tool's handler receives the tenant of the
  request first: `Tool::new(name, description, |tenant: TenantContext, principal: Principal, input| …)`. The
  `api` traits of modules take it too: `autoxide_auth::api::{Users, Accounts, AccountRecovery}`,
  `autoxide_media::api::Media`, `autoxide_notes::api::Notes`, `autoxide_content::api::LegacyMenus`.
- For module authors: the trait `autoxide_auth::api::AccountRecovery` has a new method `remove_passkeys`; only
  `auth` implements it.
- Form tokens (`GET /api/v1/antispam/token`) and `Idempotency-Key` scopes belong to one tenant: a token or a key
  of one tenant means nothing in another. `SpamGuard::issue` takes the tenant. Nothing changes for the default
  tenant: tokens and keys already handed out keep working.
- Interface flags (`/api/v1/me/flags`) are kept per tenant: the same account in two tenants has two sets.
- Internal, no change in behaviour: the code of `newsletter`, `comments`, `media` and `forms` is grouped by
  feature like `content` and `auth`, and the kernel's files sit in private groups (`contracts`, `data`,
  `security`, `ops`, `values`). Every public path (`autoxide_kernel::ai::TextModel`, …) is unchanged, and a
  test keeps it so.
- For contributors: the tests run about twice as fast. Dependencies are built with `opt-level = 1` (and the password
  hash `argon2` with `opt-level = 3`) in dev and test builds — your own code stays unoptimised, so rebuilds take
  as long as before. `./gate.sh --quick` tests only what changed since its last green run (not since `main`), and
  both gates run the test binaries in parallel (`cargo xtask test-all` in the full gate).
- Contributing: pull requests no longer edit `CHANGELOG.md`; they add a fragment to `changelog.d/`
  (`<name>.<section>.md`), folded into the changelog at release time by `cargo xtask changelog`.
- Module `orders`: events `orders.review_published` and `orders.review_moderated` now carry
  `product_rating` (`count`, `sum`: the product's current totals), which `catalog` uses for ratings.
- Search by meaning is faster on large sites (step 39): the vector comparison uses the CPU's vector instructions and
  the scan is split over the CPU cores outside the request thread — 50,000 posts in one language (100,000 chunks of
  1,024 dimensions) went from 137 ms to 20 ms on 4 cores, with the same results.

### Fixed

- Event stream (`GET /api/v1/kernel/events`, `/events/ws`): reconnecting with `Last-Event-ID` no longer
  sends that same event again when its live broadcast arrives after the reconnect.
- `catalog`: two storefront rebuilds of the same product running at once on PostgreSQL no longer both
  record `catalog.display_price_changed` (product rows are locked during the rebuild).
- `lettre` 0.11.24 (mail over SMTP): fixes RUSTSEC-2026-0560 … 0565 (STARTTLS reply injection, SMTP command
  injection, panics on malformed replies, wrong recipient for quoted local parts).
- The fake e-invoice provider of `autoxide-testkit` gives the same answer to every status check of one submission, so
  tests no longer fail when two checks run at once.
- `Throttle::hit` no longer lets extra attempts through under concurrent load: an attempt that passed the "is it
  locked?" read just before another attempt locked the key (and reset its counter) now sees the lock returned by
  its own counting statement and is refused. Seen on PostgreSQL under parallel load; SQLite and PostgreSQL alike.
- `cargo build --release` failed in `autoxide-plans` ("queries overflow the depth limit"); debug builds were fine.
- `POST /api/v1/auth/me/reauth` with a wrong authenticator code reported the error on field `code` instead of
  `totp_code`, the field that was sent.

- `GET /api/v1/auth/me` in a tenant entered through a delegation or a support grant answered `401`: it now returns
  the account and the permissions you have in that tenant, with `tenant_id`, `access` (`direct`, `delegation`,
  `support`) and `home_tenant_id`; `GET /api/v1/auth/me/memberships` returns an empty list there instead of `404`.
- A missing or ill-typed query parameter (e.g. `locale` of `GET /api/v1/content/public/posts`) answered `400
  bad_request` with the library's raw English text; it now answers `422 validation_failed` with the field in
  `errors`, translated like every other validation problem.
- `PATCH /api/v1/kernel/tenants/{id}` takes the tenant's slug as well as its id, like the other tenant endpoints.
- OpenAPI: `read_only` of tenants and the three fields of `TenantExpanded` are marked required (they are always
  present); the "Conventions" section explains how the tenant of a request is chosen (`tenant_required`,
  `tenant_not_found`, `tenant_mismatch`); descriptions of `comments.*` tenant settings no longer contain runs of
  spaces.
- Security: `GET /api/v1/auth/support-grants` and `DELETE /api/v1/auth/support-grants/{id}` checked only the
  permission, so the administrator of an ordinary tenant (who holds every permission) could list or revoke support
  grants of other tenants. They are now for platform staff in the platform tenant only, like granting
  (`403 auth.support_platform_only`).
- Adding a passkey failed on authenticators without the `credProtect` extension (the server required it): it is now
  asked for but not enforced. Signing in with a passkey still always verifies the user.
- `GET /api/v1/kernel/modules/{name}` answered 500 for modules with data upgrades (`auth`, `webhooks`).

- Lists of one tenant ordered by id (audit entries, users, roles, media, content entries, terms, authors, redirects,
  comments, bans, reports, forms, newsletter lists, subscribers, campaigns, suppressions, webhook endpoints, menus)
  have an index on `(tenant_id, id)`; without it SQLite read and sorted every row of the tenant (the audit list was
  about twice as slow after the multi-tenant change). For module authors: `tenancy::migration::list_index`.
- `./gate.sh` ran `cargo xtask api-diff` and `cargo xtask sdk --check` before it stopped on errors, so a
  breaking API change or an outdated SDK did not turn the gate red. They now run as steps like the others.
- `catalog`: the OpenAPI schema of an attribute `value` now allows any JSON value (text, number,
  `true` / `false`, list), as the API always returned and accepted.
- `auth`: a tenant split off a guarded tenant gets the guardrails in the same step that opens it, so it never serves
  a request without them.

## [0.14.0] - 2026-11-15

### Added

- `cargo xtask api-diff`: the gate refuses breaking changes to `/api/v1` against the last release tag
  (removed operations, new required parameters or fields, removed response fields, narrowed types, removed
  enum values…), each with a stable rule code and the way to do it right. Deprecated operations now carry
  `x-sunset` in the OpenAPI document.
- MCP tools have a contract like endpoints: `autoxide mcp-manifest` prints `docs/mcp-tools.json`, and
  `cargo xtask api-diff` refuses breaking changes to tools (removed tool, new required parameter, a
  read-only tool that now writes…). Modules deprecate a tool with `Deprecation::tool(…)` in
  `Module::deprecations`; `tools/list` says so and every result carries `_meta.autoxide/deprecation` and a
  warning. The module catalog lists a tool's `deprecation`.
- `cargo xtask semver`: lists breaking changes to the Rust contract (`autoxide-kernel`, `autoxide-testkit`)
  against the last release, with `cargo-semver-checks`; run when releasing. It only reports while the
  version is `0.x`, and refuses breaking changes from `1.0` or with `--deny`.
- A typed TypeScript SDK in `sdk/typescript/` (no dependencies; not on npm): `createClient`, typed paths,
  parameters, bodies and results generated from `docs/openapi.json` by `cargo xtask sdk`, `AutoxideError`,
  `paginate()`. The gate checks it matches the contract; each release attaches `autoxide-sdk-X.Y.Z.tgz`.
- Task-by-task guides in `docs/guides/` (English and Vietnamese): a website (public endpoints, `srcset`
  and WebP, ETag / 304), signing in and refreshing, API keys, safe retries, pagination, errors, and
  connecting an AI agent over MCP with every tool and its permission. Their `curl` examples run as tests
  on every build; their TypeScript examples are type-checked against the SDK in CI.
- SDK: `AutoxideError.requestId` (the `X-Request-Id` of the answer).
- For module authors (testkit): `schema_snapshot` (tables, columns, indexes of a SQLite or Postgres
  database, to compare schemas) and `TestAppBuilder::boxed_module`. Every module's real migrations are
  tested up → down → up, on an empty database and with data, on both databases.
- Property tests (`proptest`, tests only) for the input checks: email, pagination cursors, post bodies,
  slugs, CSV export, comment text and links (no HTML but safe links ever comes out).
- A machine-readable access contract: every operation in the OpenAPI document carries `x-permissions`
  (one of them is enough; `[]` for any signed-in caller) or `x-public: true`, and the module catalog gives
  each permission a `risk` (`read`, `write`, `destructive`, `sensitive_data`, `money`). The gate checks
  every endpoint answers 401 without a token and 403 `permission_denied` without the permission.
- For module authors: `Permission::with_risk`, `Risk`, `Tool::for_any_signed_in`; the OpenAPI lint asks
  every handler for `x-permissions` or `x-public`.
- An upgrade test from the last release: `cargo xtask upgrade-test` runs the previous release's Docker
  image, writes sample data through its API (users, tokens, API keys, images, posts, forms, newsletter
  lists, webhooks, menus), then runs this version on the same database and data directory and checks every
  record, the old tokens and a few writes — on SQLite and PostgreSQL. It runs in CI and before every
  release (Linux, needs Docker).

### Fixed

- The OpenAPI document declared `application/json` for error responses; it now declares
  `application/problem+json`, the media type errors are sent with.
- `GET` / `DELETE /api/v1/{comments,forms,newsletter}/data` answered a caller without the permission with
  `422` when `email` was missing; the permission is checked first now (`403`).
- MCP tools of `files` now require `files.upload` or `files.manage`, like their endpoints (a caller without
  them no longer sees them in `tools/list`).
- The OpenAPI document declared the `value` of a form answer as an object; it is any JSON value (a string,
  a number, an array or `true`), as it always was.

### Changed

- For module authors: `TestRequest::send` (testkit) checks every response against the OpenAPI document of
  the app — status, media type and body — and fails the test with the place that differs.
  `TestRequest::unchecked()` skips the check for tests that send out-of-contract answers on purpose.

## [0.13.0] - 2026-11-14

### Added

- Comments as product questions and answers: authors get badges such as `seller` or
  `verified_buyer` (codes in `badges`, computed by the module owning the target); `q` on
  `GET /api/v1/comments/public/threads` searches a target's top-level comments ignoring accents,
  exact-accent matches first; counts carry `thread_count`; `unanswered=true` on the moderation list
  and the MCP tools `comments.unanswered` and `comments.answer`; `AUTOXIDE_COMMENTS_VERIFIED_ONLY_TYPES`
  takes comments on some kinds only from verified accounts (`comments.verification_required`).
- Media: alt text per language — `PUT` / `DELETE /api/v1/media/{id}/alts/{locale}`, `alts` on every
  item, the MCP tool `media.set_alt`, languages from `AUTOXIDE_MEDIA_ALT_LOCALES` (default `en,vi`).
  The content module's public images use the alt text in the post's language when there is one.
- Interface flags per account: `GET` / `PUT` / `DELETE /api/v1/me/flags` remember dismissed hints or the
  last "what's new" seen, for the signed-in user only (at most `AUTOXIDE_USER_FLAGS_MAX`, default 500).
  Flags are part of the personal data export and are deleted with the account.
- For module authors: `Module::resource_events`, `StartContext::badge_source`,
  `StartContext::posting_verifier` and `pagination::fetch_page_tiers` (see `docs/MODULE_GUIDE.md`).
- Website menus (`menus` module, `docs/MENUS.md`): `GET`/`POST /api/v1/menus`, `GET`/`PUT`/`DELETE
  /api/v1/menus/{id}` (`If-Match` required to replace items), and the public
  `GET /api/v1/menus/public/{key}` with `ETag` and caching (`AUTOXIDE_MENUS_PUBLIC_CACHE_SECONDS`). Items
  link to addresses or to objects of any module (`ref`), take sub-items by themselves (`auto_children`),
  and carry icons, highlights, dated badges and a featured object. MCP tools `menus.*`; permissions
  `menus.read`, `menus.manage`; `autoxide task menus.import_content_menus` copies the content module's
  menus.
- The resource directory looks up many objects at once in a language (`ResourceResolver::resolve_many`),
  gives pictures (`Resource::image`) and sub-items (`has_children`, `children`). The content module
  registers categories and tags as `content.term` (public path `/<post prefix>/category/<slug>` or
  `/…/tag/<slug>`).

### Deprecated

- The content module's menu endpoints (`GET /api/v1/content/menus`, `GET`/`PUT
  /api/v1/content/menus/{key}`, `GET /api/v1/content/public/menus/{key}`), sunset 2027-05-14: use the
  `menus` module.

## [0.12.0] - 2026-11-13

### Added

- `AUTOXIDE_HTTP_DRAIN_SECONDS` (default `0`): on shutdown the server keeps handling requests
  this long while `/health/ready` answers 503 with code `shutting_down`, so a load balancer
  stops sending it requests before it stops accepting connections. `docs/DEPLOY.md` explains
  rolling updates.
- `SECURITY.md` (and `SECURITY.vi.md`): which versions get security fixes, how to report a
  vulnerability privately, response times and what is out of scope.
- Media: every smaller copy of an image also gets a WebP version, usually 55–60% lighter than
  the JPEG for photos and over 90% lighter than the PNG for images with transparency. Each
  entry of `variants` has `webp_url` (the copy's `url` plus `&format=webp`) and `webp_size`;
  the content module's public `featured_media` and `body_media` carry `webp_url` too. Run
  `autoxide task media.refresh_variants` once to add WebP copies to images uploaded before.
- The `Release` workflow is ready to publish Docker images for `linux/amd64` and `linux/arm64`
  as `ghcr.io/<owner>/autoxide:X.Y.Z` and `:X.Y`, with a signed build provenance and a signed
  SBOM; `docs/DEPLOY.md` shows how to verify them with `gh attestation verify`. It runs once
  the repository is public: this release has no published image yet — build it with
  `docker compose up -d --build`.
- `CODE_OF_CONDUCT.md`: the Contributor Covenant 3.0, with a Vietnamese translation.
- `CONTRIBUTING.md` (and `CONTRIBUTING.vi.md`): setting up a machine, the two gates, the
  rules that matter most, commits and pull requests, and the license of contributions.

### Changed

- The GitHub workflows run again on their own (CI on pushes to `main` and pull requests, a
  daily dependency audit, releases on `vX.Y.Z` tags), but only while the repository is public.
- `autoxide_media::api::MediaVariant` has a new field, `webp_url`.
- Building Autoxide compiles `libwebp` (C), like SQLite: a C compiler was already required.
- `autoxide_kernel::http::health_routes` takes a second argument, the `http::Draining` flag
  that makes `/health/ready` answer 503 while shutting down; pass `Draining::default()` where
  the server is not stopped by a signal (tests).
- `compose.yml` gives the server 40 seconds to stop (`stop_grace_period`) instead of Docker's
  10, so requests in progress get the full `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`.

### Fixed

- The installation guide (`docs/DEPLOY.md`) now says a C compiler is needed to build, and
  generates `AUTOXIDE_SECRET_KEY` with the other secrets, so a server installed by following
  it no longer warns about a missing key; `compose.yml` passes `AUTOXIDE_SECRET_KEY` through.

## [0.11.0] - 2026-11-13

### Added

- `autoxide_kernel::money`: a `Money` type for modules that handle money — an `i64` count of
  the currency's minor unit plus an ISO 4217 currency. Arithmetic returns an error instead of
  overflowing, mixing currencies is refused (`money.currency_mismatch`), and `allocate` /
  `split` divide an amount without losing a unit (100 split 3 ways is 34, 33, 33). In JSON
  the amount is a string: `{"amount": "1999", "currency": "USD"}`.
- `autoxide_kernel::rows`: `lock_one` / `lock` lock rows until the end of a write transaction
  on SQLite and PostgreSQL, and `adjust` changes a balance in one conditional update that
  never goes below a floor or overflows.
- `Database::write_with_retry` runs a write again when PostgreSQL reports a deadlock or a
  serialization failure, or SQLite stays busy.
- `autoxide_kernel::reference`: a client-chosen `reference` that is kept with a record makes
  a command run only once, however late it is sent again; different content under the same
  reference fails with `reference_reused` (422).
- The audit log is a hash chain: `autoxide doctor` reports the first entry that was changed,
  removed or inserted afterwards (`audit.chain`). Existing entries are chained when the
  database is migrated; deleting an account still removes its personal data.
- The module guide has a section on money and balances.

### Changed

- Release builds check integer overflow (`overflow-checks = true`): an overflow stops the
  request with an error instead of silently wrapping around.

## [0.10.0] - 2026-11-13

### Changed

- `forms`, `comments` and `newsletter` check email addresses the same way: at most 254 bytes in
  all, 64 bytes before the `@`, a domain with at least one dot. Before, `newsletter` accepted
  addresses up to 320 bytes (which mail servers refuse) and `comments` counted characters
  instead of bytes.

## [0.9.0] - 2026-11-13

### Added

- `autoxide task`: lists and runs maintenance tasks that modules declare (`Module::tasks`).
  The first one, `media.refresh_variants [dry_run=true]`, queues new smaller copies for images
  uploaded before `AUTOXIDE_MEDIA_IMAGE_WIDTHS` changed.

### Changed

- `autoxide-testkit`: every module's HTTP tests use `TestApp`.
- Module contract: the types modules used to build with struct literals now have constructors
  and builders (`Mail::new(..)`, `Prompt::new(..)`, `EnqueueOptions::default().unique_key(..)`,
  `Submission::new(..)`, `Delivered::new(..)` and others) and are `#[non_exhaustive]`: build
  them with those instead of struct literals.

## [0.8.0] - 2026-11-13

### Added

- `autoxide doctor [--json]`: checks the configuration, the database, the migrations, the
  signing key, file storage (writes, reads back and deletes a test file), the SMTP server and
  whether an administrator exists, and says how to fix each problem.
- Module contract: `Module::checks` declares checks for `autoxide doctor` (default: none).
- `cargo xtask new-module <module> <entity>` creates a new module from the `notes` sample.
- `autoxide-testkit`: `TestApp` builds modules the way the binary does on a test database and
  calls them through REST and a real MCP client.
- `content`: a public entry carries `body_media`, the images used in its body (in order of
  appearance, without repeats) with their size and smaller copies, so a website can build
  `srcset` and reserve room for them. An image that is no longer public is left out.

### Changed

- Module contract: public kernel types that will grow (configuration, `Problem`, `Created`,
  `BodyLimit`, `Deprecation`, `Schedule`, `ErrorKind`, `Language`, `SortValue` and others) are
  `#[non_exhaustive]`: build them with their constructors and match their enums with a `_` arm.
  `docs/MODULE_GUIDE.md` now lists the libraries that are part of the contract and the rules
  for changing it.

### Fixed

- Files: a failed upload of a small file (unwritable directory, storage refusing it) no longer
  crashes the request with a panic; it returns an error.

## [0.7.0] - 2026-11-12

### Added

- `autoxide user reset-mfa --email …`: the server operator turns off two-step sign-in of an
  account, for an only administrator who lost their device.
- Files: a daily job removes stored content that no file record points to any more (older than
  a day), such as an upload cut off between storing the content and saving its record (new
  migration).

### Fixed

- Webhooks: `autoxide jobs retry` on a failed `webhooks.send` job sends the delivery again
  instead of doing nothing.

### Security

- `POST /api/v1/auth/password-reset` answers in the same time whether or not the email has an
  account: a background job looks the account up and sends the mail a moment later.

## [0.6.0] - 2026-11-12

### Changed

- **Breaking:** `POST /api/v1/auth/me/mfa/totp` (start two-step sign-in) needs
  `{"current_password": "…"}`, like adding a passkey or an API key: a stolen access token alone
  can no longer tie someone else's authenticator app to the account.

### Fixed

- Jobs: the worker no longer waits for a whole batch before taking new jobs: each module runs up
  to `AUTOXIDE_JOBS_CONCURRENCY` jobs at once and a slow job (AI call, slow webhook) only holds
  its own slot. A job whose handler panics counts as a failed attempt; a job whose process died
  on its last attempt goes to the dead-letter queue instead of being retried forever.
- Jobs queued with a `unique_key` that already exists inside a transaction no longer break that
  transaction on Postgres.
- Events: a subscriber that panics or takes longer than 50 seconds counts as a failed delivery
  (retried later) instead of stopping event delivery; an unreadable event row is marked failed
  instead of blocking every later event; a claim is taken with the current time, so a slow
  batch can no longer let a second server deliver the same event.
- Files: an upload cut off midway (timeout, client gone) aborts the partial S3 multipart upload;
  a download the client already has (`If-None-Match`) answers 304 without reading the stored
  content.
- Content: several entries created at the same moment with the same title (automatic slug) no
  longer fail with `content.slug_taken` on Postgres.
- Faster cleanup and filtering: the hourly sign-in cleanup uses indexes and deletes in batches of
  1,000 rows; the audit log filters by `module` through an index (new migrations in `auth` and
  `audit`, applied by `autoxide migrate`).

### Security

- Resetting or changing a password also ends, in the same transaction, everything opened with
  the old password: a pending email change (its confirmation link stops working), a passkey
  registration not finished yet, and a sign-in waiting for its two-step code. A reset also removes
  passkeys and API keys in that same transaction.
- A session or API key is granted only if the password just checked is still the current one
  and the account is still active: a password reset that lands between the check and the grant
  wins.
- Confirming a new email address voids password-reset mails sent to the old one.
- Disabling or deleting a user while someone changes their roles no longer risks a deadlock on
  Postgres.
- Requests whose client address is an IPv4 address written as IPv6 (`::ffff:a.b.c.d`, when the
  server listens on `[::]`) are rate-limited per address again, instead of all sharing one
  limit.
- `Idempotency-Key`: a temporary refusal (429, 408) is no longer stored and replayed; a request
  that timed out or crashed after it may have taken effect answers a retry with
  `409 idempotency_result_unknown` instead of running again; responses over 256 KiB are not
  stored (`409 idempotency_result_too_large` on a retry); `If-Match` is part of the request's
  fingerprint and `ETag` is replayed.
- The NUL character (`\u0000` in JSON, `%00` in a URL) is refused everywhere with
  `400 invalid_character`; before, Postgres answered 500 while SQLite stored it.
- `/health/ready` asks the database at most once a second, however often it is called.
- The `method` label of HTTP metrics only takes standard methods (others count as `other`).
- Webhooks: creating an endpoint and rotating its secret answer with `Cache-Control: no-store`;
  events about endpoints carry only the origin of the URL (paths and queries often hold
  tokens); more IPv6 forms that embed private IPv4 addresses (6to4, IPv4-compatible) and the
  remaining special ranges are refused as targets.
- Files: names with invisible formatting characters (such as right-to-left override) are
  refused.
- Mail: only a permanent SMTP refusal that blames the recipient address (enhanced status
  `5.1.x` / `5.2.x`) emits `mail.delivery_failed`; other permanent errors (wrong SMTP password,
  sender not allowed, sending quota) are retried and then land in the dead-letter queue, so a
  misconfigured SMTP server no longer gets every newsletter subscriber blocked.
- Backups and the scratch copy made during a restore are created readable by their owner only
  (`0700` directories, on Unix).

## [0.5.0] - 2026-11-12

### Added

- Installed-module catalog for admin screens and AI agents: `GET /api/v1/kernel/modules` and
  `GET /api/v1/kernel/modules/{name}` (with migration status), MCP tools `kernel.list_modules` and
  `kernel.get_module`, permission `kernel.modules.read`.

## [0.4.0] - 2026-11-12

### Added

- `AUTOXIDE_HTTP_TRUSTED_PROXIES`: list the addresses and ranges of your proxies instead of
  counting them. The client-address header is then read only from a trusted proxy, and the
  client is the last address in it that is not a trusted proxy — safe even when visitors can
  reach one of your proxies directly.
- The server warns at startup when `AUTOXIDE_SECRET_KEY` is not set.

### Changed

- **Breaking:** hashed IP addresses differ per module (forms, newsletter, comments): one
  visitor's records can no longer be linked across modules. Hashes stored before this version
  stop matching new ones, so comment bans by network fingerprint made before it no longer
  apply — ban again from a newer comment.

### Security

- Newsletter: a public sign-up only checks the data and the anti-spam token, then queues a job
  that stores it and sends the confirmation mail. The answer now takes the same time whether
  the address is new, already subscribed or blocked. The confirmation mail leaves a moment
  later, once the job worker picks the job up.
- Comments: a display name written entirely in Cyrillic or Greek letters that look like Latin
  ones (`аdmіn`) counts as the Latin name — it can no longer pass the reserved-name list or take
  another person's name. Existing profiles are re-keyed by a migration.

## [0.3.0] - 2026-11-12

### Changed

- **Breaking:** a signed-in caller skips the anti-spam checks for anonymous visitors only with
  `forms.submit` (forms) or `newsletter.subscribe` (newsletter sign-ups) — give these to your
  website server's API key. Other accounts must send a form token like anyone else.
- Changing a form's `notify_emails` also needs `forms.read`; turning on `new_posts: send` for a
  newsletter list needs `newsletter.send`; editing a scheduled campaign puts it back to draft.
- `AUTOXIDE_NEWSLETTER_CONFIRM_MAILS_PER_DAY` counts sign-up requests that may send a mail, not
  mails sent.
- Comments: `PATCH /api/v1/comments/public/comments/{id}` also returns `status` (an edit of a
  shown comment may wait for approval again); deleting an unknown id answers like a real delete.

### Security

- Webhooks are sent only to public addresses: private, local and link-local addresses
  (including names that resolve to them, checked when connecting) are refused unless
  `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`; the delivery log keeps only a short reason.
- Responses holding a one-time secret (new API keys, tokens, recovery codes, the TOTP secret)
  carry `Cache-Control: no-store` and are never stored for `Idempotency-Key`; a repeat gets
  `409 idempotency_result_not_kept`. The MCP tool `auth.create_api_key` is marked the same way.
- Uploads larger than `AUTOXIDE_HTTP_BODY_LIMIT_BYTES` sent with `Idempotency-Key` are no longer
  held in memory before the handler checks permissions.
- Deleting an account also clears the email and name from the audit entries about it, and the
  erasure event is retried until every module is done instead of giving up after ten tries.
- Two last administrators removing each other at the same time can no longer leave none
  (Postgres).
- A tampered list cursor of the wrong type answers `invalid_cursor` on both databases instead
  of a server error on Postgres.
- Media: an SVG with anything that can run (`<script>`, `on…=` attributes, `javascript:` links,
  embedded HTML) anywhere in the file is refused (`media.svg_active_content`); alt text
  suggestions always send a re-encoded copy without metadata; images whose file is far larger
  than their pixels get no smaller copies; a suffix `Range` on an empty file answers `416`.
- Content:
  - unpublishing or archiving cancels pending scheduled publishes, which could publish the
    entry again;
  - callers with only `content.publish_own` cannot republish an archived entry
    (`content.archived`), set `published_at`, or publish over an editor's redirect
    (`content.path_has_redirect`);
  - callers with only `content.write_own` always get `ai_generated: true`, may attach only
    their own author profiles and may place pages only under their own pages;
  - redirects and menu links refuse `//host`;
  - public search `q` is capped at 200 characters;
  - the public preview no longer shows internal user ids;
  - setting terms or authors is safe under concurrent requests on Postgres;
  - deleting an account also clears who asked for review and who reviewed AI content, while
    `ai_reviewed` stays shown.
- Comments: a few anonymous reports can no longer get an old comment deleted by the daily
  clean-up (only comments that were never shown expire); editing an approved comment goes
  through moderation again; trust from earlier approval counts only comments still shown; names
  refuse invisible and mixed-script characters; races around replies and hard deletes fixed.
- A form token sent again no longer counts towards the per-address and per-email limits, so
  nobody can block someone else's email that way.
- Forms: email addresses are checked in bytes like the mail library, so a long Unicode address
  no longer breaks admin notifications (or gives a server error on PostgreSQL); erasing by email
  finds every answer with that address; submissions to a form deleted meanwhile are refused.
- Newsletter: someone who unsubscribed (or never confirmed) must confirm by mail even on
  single opt-in lists; the answer to a sign-up no longer depends on whether a mail was queued.
- Mail templates are filled in one pass, so `{…}` in submitted text no longer breaks them.
- Shared resource lookups no longer expose titles of unpublished content; the audit log keeps
  only a hash of the address of a mail refused for good.

## [0.2.0] - 2026-11-12

### Added

- Shared building blocks for anything the public sends (used by forms, newsletters and
  comments): a signing key for the whole server (`AUTOXIDE_SECRET_KEY`, optional — generated
  once and kept in the database when unset); form tokens from
  `GET /api/v1/antispam/token?scope=…` with a trap field, a minimum fill time, rate limits by
  hashed IP and email, and an optional ALTCHA proof-of-work challenge
  (`AUTOXIDE_ANTISPAM_*`, off by default); `AUTOXIDE_HTTP_PUBLIC_URL` for absolute links in
  mail; `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` for a CDN in front of a website server in front
  of the API. Raw IP addresses are never stored, only keyed hashes.
- Mail: `Reply-To`, `List-Unsubscribe` and `List-Unsubscribe-Post` headers, a key that stops
  the same mail from being queued twice, and an event `mail.delivery_failed` when the
  receiving server refuses a mail for good.
- The audit log (`actor_kind`) and webhooks (`data.actor.kind`) tell apart changes made by
  the system, by a user, and by an anonymous visitor (`public`).
- Comments (`/api/v1/comments`, guide in `docs/COMMENTS.md`): two-level comments on any
  allowed target type (checked through the resource directory, e.g. `content.entry`), from
  signed-in users with a display name of their own or from guests (optional) with an edit
  token. A fixed moderation pipeline (closed target, length, duplicates, bans, banned and
  suspect words, too many links, anti-spam) with `pre`, `first_time` or `post` moderation per
  target type, for guests and users separately; approval history counts by account only.
  Plain-text bodies returned as escaped HTML with `http(s)` links marked
  `nofollow ugc noopener`. Author edits within a time window, soft delete that keeps the
  thread, reports that hold a comment at a threshold, bans by user, email or hashed IP with
  an optional end, open / closed targets, counts for up to 100 targets at once, opt-in reply
  mails to verified addresses, export and erasure by email, automatic deletion of old pending
  and spam comments. Permissions `comments.post`, `comments.read`, `comments.moderate`,
  `comments.manage`, `comments.export`; four MCP tools. New settings `AUTOXIDE_COMMENTS_*`.
- Newsletters (`/api/v1/newsletter`, guide in `docs/NEWSLETTER.md`): lists with titles in
  English and Vietnamese, public sign-up through the same anti-spam checks as forms (the
  answer never tells whether an address was already known), double opt-in confirmed by a
  `POST` from the website, one-click unsubscribe (RFC 8058 `List-Unsubscribe` headers on every
  campaign mail) and a preferences page by token. Campaigns: drafts, scheduling, sending in
  batches at a configured rate, pause, resume and cancel, a test mail; re-runs never send
  twice. A suppression list fed by permanent delivery failures, `POST /bounces` (hard, soft
  with a threshold, complaint) and manual entries. Optional campaigns for new posts of the
  content module. Advertising mails get a configurable subject label and a daily limit per
  address. Export and erasure by email, import with a consent source. Permissions
  `newsletter.read`, `newsletter.manage`, `newsletter.send`, `newsletter.export`; six MCP
  tools. New settings `AUTOXIDE_NEWSLETTER_*`.
- `autoxide openapi` (and the test that keeps `docs/openapi.json` in sync) now fails when two
  modules declare a schema with the same name but different content, instead of silently
  keeping one.
- Forms (`/api/v1/forms`, guide in `docs/FORMS.md`): forms defined through the API with a
  closed list of field types (text, email, phone, textarea, number, select, radio, checkbox,
  date, hidden, consent), labels in English and Vietnamese, and versions so old submissions
  keep their labels. Public endpoints show a form and take submissions: every answer is
  checked on the server and every problem reported at once; a trap field, a signed form
  token, an optional ALTCHA challenge and rate limits by hashed IP and email hold spam back,
  and the answer is the same whether a submission is accepted, held or dropped. Sending the
  same form token again returns the first answer. An inbox with statuses, accent-insensitive
  search and CSV export (guarded against formula injection), notification mail to
  administrators with `Reply-To` set to the sender, export and erasure by email, automatic
  deletion after a retention period, consent proof. Permissions `forms.read`,
  `forms.manage`, `forms.review`, `forms.export`; seven MCP tools, including creating and
  changing forms. New settings `AUTOXIDE_FORMS_*`.
- AI helpers (guide in `docs/AI.md`): an SEO check without AI
  (`GET /api/v1/content/entries/{id}/seo-check`); SEO suggestions
  (`POST …/seo-suggestions`) and alt text suggestions (`POST /api/v1/media/{id}/alt-suggestions`,
  from a small copy; private images only with `AUTOXIDE_MEDIA_AI_SEND_PRIVATE=true`) that save
  nothing; translation into the draft of a translation (`POST …/translate` → `202`, a
  background job that keeps structure, links and images, never overwrites a translation
  changed meanwhile and never publishes; `GET /api/v1/content/translation-requests/{id}`,
  events `content.translation_*`, `translation_outdated`); search by meaning combined with
  word search (`GET /api/v1/content/search`, `GET /api/v1/content/public/search` off by
  default), same results on SQLite and PostgreSQL. MCP tools `content.seo_check`,
  `content.suggest_seo`, `content.translate`, `content.get_translation_request`,
  `content.search`, `media.suggest_alt`. New settings `AUTOXIDE_MEDIA_AI_SEND_PRIVATE`,
  `AUTOXIDE_CONTENT_TRANSLATE_BATCH_TOKENS`, `AUTOXIDE_CONTENT_PUBLIC_SEMANTIC_SEARCH`,
  `AUTOXIDE_CONTENT_PUBLIC_SEARCH_PER_MINUTE`.

- AI connection (module `ai`, off by default): one interface for every module to generate
  structured answers and embeddings, with two adapters — `anthropic` (Claude, Messages API)
  and `openai` (the Chat Completions format: OpenAI, Google Gemini, Ollama, vLLM, LM Studio,
  OpenRouter…) — plus an `/embeddings` client. Every answer follows a JSON Schema and is
  checked again by the server; a daily token limit is kept in the database
  (`AUTOXIDE_AI_DAILY_TOKEN_LIMIT`). `GET /api/v1/ai/status` and the MCP tool `ai.status`
  (permission `ai.view`) tell what is on; `autoxide ai check` tries the settings against the
  provider. New settings `AUTOXIDE_AI_*` and `AUTOXIDE_EMBEDDING_*`.

- AI agents may be limited to their own work: permissions `content.write_own` and
  `content.publish_own` (only entries created by the same user with the same API key), review
  requests (`POST/DELETE /api/v1/content/entries/{id}/request-review`, events
  `content.review_requested` / `content.review_withdrawn`, MCP tool `content.request_review`),
  `ai_generated` on entries and `ai_reviewed` on the published version (only a signed-in person
  can confirm a review), `created_via` in the admin API. MCP tools may accept an alternative
  permission. Requests made with an API key are rate limited per key
  (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`, `…_BURST`).
- Content (`/api/v1/content`, guide in `docs/CONTENT.md`): posts and pages with a draft kept
  apart from the published version, a JSON body (ProseMirror / Tiptap) checked against an
  allowlist, slugs made from titles (`Đường đến Đà Lạt` → `duong-den-da-lat`), revisions with
  restore, scheduled publish and take-down, nested pages with addresses computed by the
  server and automatic `301` redirects when they change (`410` once removed), manual
  redirects, translations (one entry per language, no fallback), categories, tags, author
  profiles, menus, SEO fields. Public endpoints for the website (`/public/resolve`, posts,
  menus, terms, authors, sitemap, feed) never return drafts and answer `304` to a matching
  `ETag`; signed draft preview links. `If-Match` is required on every change. Events carry
  the addresses to purge from a website cache. Permissions `content.read`, `content.write`,
  `content.publish`, `content.manage`; nine MCP tools (`content.list` … `content.resolve`)
  that take the entry `version`. New settings `AUTOXIDE_CONTENT_*`.
- Text search ignores accents as well as case: `da lat` finds `Đà Lạt` (users, media items,
  media tags), the same on SQLite and PostgreSQL.
- Media library (`/api/v1/media`, guide in `docs/MEDIA.md`): images, video, audio and
  documents in nested folders. Uploads are checked against their real type (first bytes),
  raster images get their width and height, duplicates are reported. Items can be public
  (no sign-in needed) or private; content is served with byte ranges, `HEAD`, `304`, safe
  headers (`inline` only for raster images, `nosniff`, a sandboxing CSP) and long caching
  for versioned URLs. Edits need `If-Match`; content can be replaced keeping the id. A
  trash with restore and purge, and daily cleanup jobs. Permissions `media.read`,
  `media.write`, `media.purge`; MCP tools `media.list`, `media.get`, `media.update`,
  `media.trash`. New settings `AUTOXIDE_MEDIA_MAX_BYTES`, `AUTOXIDE_MEDIA_ALLOWED_TYPES`,
  `AUTOXIDE_MEDIA_TRASH_DAYS`.
- Media: smaller copies of JPEG, PNG, GIF and WebP images made in the background
  (`variants`, `?w=` on the content URL; widths set by `AUTOXIDE_MEDIA_IMAGE_WIDTHS`), tags
  next to folders (`tags` on upload and edit, `?tag=` filter, `/api/v1/media/tags`), and the
  MCP tools `media.upload` (base64, up to 1 MiB) and `media.list_tags`.
- Every `GET` that returns an `ETag` answers `304 Not Modified` to a matching
  `If-None-Match`.
- For module authors: lists sorted by another column (`pagination::fetch_page_by`), shared
  text search (`search`), public endpoints (`Option<Principal>`), mandatory `If-Match`
  (`IfMatch::required`, `428`), and byte-range reads and prefix listing in `Storage`.

- Session management: `GET /api/v1/auth/me/sessions` lists your signed-in devices,
  `DELETE /api/v1/auth/me/sessions/{id}` signs one out, `DELETE /api/v1/auth/me/sessions`
  signs out all (or all but `keep`); administrators use
  `DELETE /api/v1/auth/users/{id}/sessions`. Token responses carry `session_id`.
- Account deletion (`DELETE /api/v1/auth/me`, `DELETE /api/v1/auth/users/{id}`) and personal
  data export (`GET /api/v1/auth/me/export`) across every module. Modules join through
  `autoxide_kernel::privacy` (`PersonalData`, the `auth.user_deleted` event).
- User search: `GET /api/v1/auth/users?search=…` (and `search` in the `list_users` MCP
  tool) finds users by email or name, in any case.
- Protection against overwriting someone else's change: `GET` of a user, role, note or
  webhook endpoint returns an `ETag`; send it in `If-Match` with `PATCH`/`PUT` to get `412`
  (code `precondition_failed`) instead of overwriting a newer version.
- MCP tools for roles, API keys, the audit log and files (content as base64, up to 1 MiB).
- Webhooks (`/api/v1/webhooks`, permission `webhooks.manage`): events are sent to your
  `https://` endpoints, signed following Standard Webhooks, retried for about two hours,
  with a delivery log. New settings `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` and
  `AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`.

### Changed

- Two built-in modules, `kernel` and `antispam`, are always registered: `autoxide migrate`
  lists them and creates their tables. The login throttle and the password reset and email
  verification tokens of `auth` move to shared tables during `autoxide migrate`; links in
  mails already sent keep working.
- With `AUTOXIDE_HTTP_CLIENT_IP_HEADER`, the client address is read
  `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` entries from the end of the header, across all its
  lines (the default `1` keeps the previous behaviour).
- A mail refused for good by the receiving server (SMTP `5xx`) is no longer retried.
- Deleting a post or page needs the new permission `content.delete`; `content.publish` no
  longer includes it. The `admin` role has every permission, as before; give
  `content.delete` to other roles that should delete.
- Validation reports every problem of a request at once (for example a bad email and an
  empty name together). Webhook endpoints report a non-`https` address or an unknown event
  as field errors (`url`, `events[i]`) like roles and API keys do.
- Creating a record answers `201` with a `Location` header. The OpenAPI document declares
  `Accept-Language` and `Idempotency-Key` on each endpoint and has a `servers` entry.
- MCP tool results have the same shape as REST: lists are `{"data": […], "pagination": …}`
  instead of being wrapped in a second `data`.

- Creating an API key (`POST /api/v1/auth/api-keys`) and starting a passkey registration
  (`POST /api/v1/auth/me/passkeys/registration`) now need `current_password` in the body.
- Resetting a password by email also removes the account's passkeys and API keys, so
  whoever had taken over the account loses every way back in.
- Idempotency keys are scoped to the caller: a request that is not signed in is never
  stored, and two users using the same key do not see each other's answers.

### Fixed

- `docs/openapi.json` (and `/api/v1/openapi.json`) is valid again: the `order` parameter of
  list endpoints referred to a schema missing from the document, so validators and SDK
  generators rejected it. The quality gate now checks every `$ref`.
- MCP tool descriptions are in English only.

### Security

- Concurrent wrong passwords or codes can no longer go past the login throttle; wrong
  codes when turning off two-step sign-in or replacing recovery codes are counted too.
- A refresh racing with disabling the account can no longer issue a new token.
- `auth.users.manage` no longer lets someone reset two-step sign-in, disable, delete, sign
  out or set the first password of a user who has permissions they lack (code
  `auth.target_has_more_permissions`), through REST or MCP.
- Finished jobs drop their payload, so links with tokens do not stay in the database.
- The rate limiter reads only the last value of the client IP header, as added by your
  proxy; `autoxide restore` refuses backups that contain symbolic links; idempotency waits
  for a request body no longer than the request timeout.

## [0.1.0] - 2026-11-11

First release: the complete core.

### Added

- Foundation: configuration from the environment or `.env` with full validation,
  SQLite and PostgreSQL with per-module migrations, one error type, HTTP API under
  `/api/v1` with an OpenAPI document (`/api/v1/openapi.json`), health checks, structured
  logs, Prometheus metrics, OpenTelemetry tracing, a command-line interface.
- Accounts: sign-in with short-lived access tokens and rotating refresh tokens, roles
  and permissions, API keys for programs and AI agents, two-step sign-in (TOTP and
  recovery codes), passkeys (WebAuthn), password reset and change, email verification
  and email change, login throttling, rate limiting.
- Events and an append-only audit log; a job queue stored in the database with retries,
  schedules and a dead-letter queue.
- Error messages in English and Vietnamese; idempotency keys for safe retries.
- Mail over SMTP (or files during development); file storage on local disk or S3 with
  size and type limits.
- An MCP endpoint (`/mcp`) so AI agents can call the system as tools, with the caller's
  permissions.
- A sample module (`notes`) and a guide for writing modules.
- Tooling: `autoxide copy` between SQLite and PostgreSQL, `autoxide backup` and
  `autoxide restore`, benchmarks and a load test, Docker image and Compose file, CI.

[Unreleased]: https://github.com/thuongtamduy/autoxide/compare/v0.21.0...HEAD
[0.21.0]: https://github.com/thuongtamduy/autoxide/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/thuongtamduy/autoxide/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/thuongtamduy/autoxide/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/thuongtamduy/autoxide/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/thuongtamduy/autoxide/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/thuongtamduy/autoxide/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/thuongtamduy/autoxide/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/thuongtamduy/autoxide/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/thuongtamduy/autoxide/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/thuongtamduy/autoxide/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/thuongtamduy/autoxide/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/thuongtamduy/autoxide/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/thuongtamduy/autoxide/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/thuongtamduy/autoxide/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/thuongtamduy/autoxide/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/thuongtamduy/autoxide/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/thuongtamduy/autoxide/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/thuongtamduy/autoxide/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/thuongtamduy/autoxide/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/thuongtamduy/autoxide/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/thuongtamduy/autoxide/releases/tag/v0.1.0
