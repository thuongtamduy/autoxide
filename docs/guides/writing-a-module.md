# Writing a module in your own repository

Vietnamese: [`writing-a-module.vi.md`](writing-a-module.vi.md).

Autoxide is a core that modules plug into. Your module does not have to live in the Autoxide repository, and you do not fork anything: you keep a repository of your own with **your module** (a library crate) and **your server** (a five-line binary that runs the official modules plus yours). Your module gets everything a built-in module gets: settings, migrations, permissions, events, background jobs, REST routes in the OpenAPI document, MCP tools for AI agents, and translations.

This guide goes from an empty directory to a module that runs, has tests on SQLite and PostgreSQL, and is part of a server. Everything shown here is the example in [`examples/external-module`](../../examples/external-module), which CI builds and tests on every change — when in doubt, read the file there. The reference for each part of the module contract is [`docs/MODULE_GUIDE.md`](../MODULE_GUIDE.md).

## What you need

- Rust 1.99 or newer, in the version of the Autoxide release you build on (its `rust-toolchain.toml`) or newer; `rustup update stable` is enough. Installing the `cargo autoxide` command from a tag needs a release that contains it (`v0.21.0` does not): see [Getting started](../GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new).
- Nothing else for SQLite. For the PostgreSQL tests, a PostgreSQL 16 or newer server and a user that may `CREATE DATABASE` (for example `docker run --rm -e POSTGRES_PASSWORD=postgres -p 5432:5432 postgres:16-alpine`).

## 1. The workspace

One repository, two crates: the module and the server. To get this whole layout generated — a copy of the example with your names — install the `cargo autoxide` command once (`cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli`, with the release you build on; no checkout of Autoxide needed) and run `cargo autoxide new <module>` (for example `cargo autoxide new bookmarks`; `--entity <name>` when the singular is not the name without its final `s`, `--dir <folder>`, `--db postgres` for `.env.example`), then read on to see what each part does. The new folder builds and passes its tests at once; it also has a `README.md` + `README.vi.md`, an `AGENTS.md` with the rules for AI agents working in it (`CLAUDE.md` links to it, and short versions for Cursor and Copilot sit in `.cursor/rules/` and `.github/copilot-instructions.md`), and `.github/workflows/ci.yml`, which runs `check.sh` on SQLite and PostgreSQL once you push it. Add `--core-path <checkout>` to depend on a local checkout of Autoxide instead of the release tag (to try a change of the core).

```text
acme/
├── Cargo.toml          the workspace
├── rust-toolchain.toml
├── .cargo/config.toml  build flag for the bundled SQLite
├── clippy.toml
├── check.sh            format, lints, tests on both databases
├── README.md, README.vi.md
├── AGENTS.md           rules for AI agents (CLAUDE.md links to it)
├── .github/workflows/ci.yml
├── bookmarks/          your module: crate `acme-bookmarks`
│   ├── Cargo.toml
│   ├── locales/vi.json
│   └── src/
└── server/             your server: crate `acme-server`, binary `acme`
    ├── Cargo.toml
    └── src/main.rs
```

The workspace `Cargo.toml` names the core once. Depend on a **release tag**, so that your build does not change until you choose a newer release:

```toml
[workspace]
resolver = "3"
members = ["bookmarks", "server"]

[workspace.dependencies]
autoxide = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
autoxide-kernel = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
autoxide-testkit = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }

serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
tracing = "0.1"
uuid = { version = "1", features = ["v7"] }
```

Three things to know:

- **All three core crates use the same tag.** Cargo then builds one copy of the kernel; two tags would give two kernels whose types do not match.
- **Libraries under the core are not part of the module contract.** A new major version of `sea-orm`, `axum`, `utoipa`… changes the kernel, not your module: modules reach them through the kernel's layers (`autoxide_kernel::db`, `autoxide_kernel::http`, `autoxide_kernel::time` — see "Stability of the module contract" in [`MODULE_GUIDE.md`](../MODULE_GUIDE.md)). Only the vocabulary libraries (`serde`, `serde_json`, `uuid`, `tokio`, `tracing`…) are shared with the core; keep their major versions. The module does not declare `sea-orm`, `axum`, `utoipa` or `validator` at all (`cargo autoxide check` refuses them). The core turns on the features it needs (database drivers, the async runtime); you add only what your code uses.
- **Library versions.** A git dependency does not bring the core's `Cargo.lock`: cargo picks the newest compatible version of every library. To start from exactly the versions the release was tested with, copy the `Cargo.lock` of the tag into your repository before the first build (cargo trims what you do not use). Commit your `Cargo.lock`.

[The example's `Cargo.toml`](../../examples/external-module/Cargo.toml) also sets the lints of the core (no `unsafe`, no `unwrap` outside tests) and a build profile that keeps test programs small; copy both, with [`clippy.toml`](../../examples/external-module/clippy.toml) and [`.cargo/config.toml`](../../examples/external-module/.cargo/config.toml): it builds the bundled SQLite with `SQLITE_ENABLE_QPSG`, without which SQLite re-compiles most statements on every run (about twice the CPU per request; `autoxide doctor` warns).

## 2. The module crate

`bookmarks/Cargo.toml` lists what the module's code uses; the test kit is a dev-dependency:

```toml
[package]
name = "acme-bookmarks"
version = "0.1.0"
edition = "2024"

# The module's name, for `#[derive(Record)]` to check that every table is named `bookmarks_…`.
[package.metadata.autoxide]
module = "bookmarks"

[dependencies]
autoxide-kernel.workspace = true
serde.workspace = true
serde_json.workspace = true
tracing.workspace = true
uuid.workspace = true

[dev-dependencies]
autoxide-testkit.workspace = true
tokio.workspace = true
```

The module's **name** — here `bookmarks` — is the prefix of everything it owns: tables `bookmarks_…`, routes under `/api/v1/bookmarks`, permissions, events, jobs, error codes and MCP tools named `bookmarks.…`. Choose a name no official module has.

A module crate shows exactly two things to other crates: `pub mod api` (traits and types other modules may use) and `pub fn module()`. Everything else is private. Start with one file per role:

| File | What it holds |
| --- | --- |
| [`src/lib.rs`](../../examples/external-module/bookmarks/src/lib.rs) | the `Module` implementation: what the module declares to the core |
| [`src/api.rs`](../../examples/external-module/bookmarks/src/api.rs) | the contract for other modules |
| [`src/config.rs`](../../examples/external-module/bookmarks/src/config.rs) | settings |
| [`src/migration/`](../../examples/external-module/bookmarks/src/migration/mod.rs) | tables |
| [`src/entity.rs`](../../examples/external-module/bookmarks/src/entity.rs) | the record of each table (`#[derive(Record)]`) |
| [`src/permissions.rs`](../../examples/external-module/bookmarks/src/permissions.rs) | permissions |
| [`src/events.rs`](../../examples/external-module/bookmarks/src/events.rs) | events |
| [`src/service.rs`](../../examples/external-module/bookmarks/src/service.rs) | all the logic |
| [`src/http.rs`](../../examples/external-module/bookmarks/src/http.rs) | REST handlers |
| [`src/tools.rs`](../../examples/external-module/bookmarks/src/tools.rs) | MCP tools |
| [`src/retention.rs`](../../examples/external-module/bookmarks/src/retention.rs) | a scheduled background job |
| [`locales/vi.json`](../../examples/external-module/bookmarks/locales/vi.json) | Vietnamese texts |
| [`src/tests.rs`](../../examples/external-module/bookmarks/src/tests.rs) | tests |

`lib.rs` is the table of contents. `manifest` declares everything known before the server starts; `start` builds the service and registers what needs it:

```rust
pub mod api;
// … private modules …

pub fn module() -> impl Module {
    BookmarksModule::default()
}

impl Module for BookmarksModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("bookmarks", "Bookmarks: links each user keeps, with a title.")
            .depends_on(["auth"])
            .migrations(migration::all)
            .records([RecordInfo::of::<entity::Bookmark>()])
            .permissions(permissions::all())
            .events(events::all())
            .translation("vi", include_str!("../locales/vi.json"))
            .schedules([retention::schedule()])
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(BookmarksConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(BookmarkService::new(context.kernel()?));
        context.subscribe(Subscription::new(USER_DELETED, service.clone()))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // … the scheduled job …
        context.provide::<dyn api::Bookmarks>(service)
    }
}
```

The rules that matter most, each shown in the example file named:

- **Tables** (`migration/`, `entity.rs`): named `bookmarks_…`; ids are UUIDv7 made in the application; a table that holds a customer's data has a `tenant_id` column, and every key and index starts with it; no foreign key to a table of another module — keep the id only. A migration implements `autoxide_kernel::migration::Migration`: `up` and `down` only record steps in a `Plan` (tables, indexes and columns with the schema builder, not SQL, so one migration runs on both databases; a data step is a `DataStep`), and every migration has a `down`. A released migration is never edited: add a new one.
- **Helper tables** (`migration/mod.rs`): `Outbox::record` needs a `bookmarks_events` table and the job queue a `bookmarks_jobs` table. Do not write them yourself — the kernel defines them, and one call adds both in their current shape after your own migrations:

  ```rust
  use autoxide_kernel::migration::{HelperTable, Migration, helper_tables};

  pub(crate) fn all() -> Vec<Box<dyn Migration>> {
      let mut migrations: Vec<Box<dyn Migration>> =
          vec![Box::new(m0001_create_bookmark::Migration)];
      migrations.extend(helper_tables("bookmarks", &[HelperTable::Events, HelperTable::Jobs]));
      migrations
  }
  ```

  Ask only for what the module uses (`&[HelperTable::Events]` for a module without jobs). Each helper table is its own chain of migrations with fixed names, so a table you need later is one more call **at the end** of the list, never a change to an earlier one. The official modules of the core keep their older step-by-step lists, because those names are already recorded in existing databases.
- **Logic in the service** (`service.rs`): every method takes the `TenantContext` of the customer, reads through `tenant.db().read()` and writes in one short `tenant.db().begin_write()` transaction; these handles filter every query by the customer, so the module never writes the `tenant_id` filter itself. A write records its event in the same transaction (`Outbox::record`).
- **Handlers and tools only call the service** (`http.rs`, `tools.rs`): take the input (`ValidJson<T>`), check the permission (`principal.require(&BOOKMARKS_WRITE)?`), call one service method, return `Data<T>`, `Page<T>` or `Created<T>`. Routes are registered with `routes!`, which puts them in the OpenAPI document; the `///` comment and every response `description` are copied there, so write them in English for the API's callers.
- **Errors** carry a stable `code` with the module prefix (`bookmarks.url_taken`) and an English text; the Vietnamese text goes under the same code in `locales/vi.json`.
- **Settings** (`config.rs`) are declared once with `Setting` and read through `ConfigReader`, never `std::env::var`. Use a prefix of your own (`ACME_…`); `AUTOXIDE_…` belongs to the core.
- **Both databases, always.** Do not use a type, function or syntax only one of them has.

## 3. The server

`server/Cargo.toml`:

```toml
[package]
name = "acme-server"
version = "0.1.0"
edition = "2024"

[[bin]]
name = "acme"
path = "src/main.rs"

[dependencies]
acme-bookmarks = { path = "../bookmarks" }
autoxide.workspace = true
```

`server/src/main.rs` is the whole program:

```rust
use std::process::ExitCode;

fn main() -> ExitCode {
    autoxide::Autoxide::new()
        .name("acme")
        .version(env!("CARGO_PKG_VERSION"))
        .module(acme_bookmarks::module)
        .run()
}
```

`Autoxide::new()` is the official program with every official module; `.module(…)` adds yours, one line each. Your modules start after the official ones, in the order added, so they can `require` any trait an official module provides, and a module of yours that uses another of yours comes after it. `.run()` gives the binary the standard command line.

## 4. Run it

From the workspace directory. The first build compiles the whole core into your workspace's own `target/` directory. In the release trial it took **about 30 minutes** in a debug build on a 4-core machine (32 min 08 s measured, while a second build ran on the same machine). Later builds reuse that work and only recompile your own crates. To keep the cost to once per machine:

- Keep `target/` between runs: do not run `cargo clean`, and in CI cache it — the generated `.github/workflows/ci.yml` already does this with `Swatinem/rust-cache`, so only the first CI run is slow.
- Start the first build before you read on (`cargo build`, or `cargo test --no-run`); the commands below then start at once.

Measured on an idle machine (4 cores of an Intel Xeon at 2.1 GHz, 15 GB RAM, Rust 1.100.0, `examples/external-module` with the `Cargo.lock` of the release copied in, December 2026), building the server of a module workspace:

| Build | Time |
| --- | --- |
| Debug, first build (empty `target/`, 3.3 GB) | 23 min (1380 s) |
| Debug, again after changing your own module | 7 s |
| Debug, first build with `sccache` (empty cache, 717 MB) | 24 min 11 s (1451 s), about 5% slower than without |
| Debug, after `rm -rf target` with `sccache` already filled | 1 min 18 s (78 s) |
| Release, first build (`cargo build --release`, 3.5 GB) | 32 min 11 s (1931 s) |
| Release, again after changing your own module | 21 s |

- A release build is **not** a way to save time: its first build is about 40% longer than a debug build. Use it for the binary you deploy, not for working on a module.
- `sccache` does not speed up the first build on a machine, it is slightly slower. It pays off when `target/` is thrown away and the same dependencies are built again: after `cargo clean`, in a second checkout of your workspace, or in CI runners that keep the cache folder. Use it with `RUSTC_WRAPPER=sccache` (`cargo install sccache --locked` once, `SCCACHE_DIR` to choose the cache folder); keep `Swatinem/rust-cache` in CI if you do not set up a persistent cache folder.
- Your own module is small: with the core already built, a change to it rebuilds in seconds.

```bash
cargo run -p acme-server -- config                # every setting, yours included; checks them
cargo run -p acme-server -- migrate up            # creates the tables of every module, yours included
AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL=admin@example.com \
AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD='correct horse battery staple' \
  cargo run -p acme-server -- serve               # http://127.0.0.1:8080; creates the first administrator
```

Which modules run is a setting, `AUTOXIDE_MODULES` (see [`docs/MODULES.md`](../MODULES.md)): by default every official module and every module you added; `AUTOXIDE_MODULES=official,-bookmarks` turns yours off, and a module turned on brings the modules it names in `Manifest::depends_on`. `acme modules` lists every module with its tier, whether it is on, and what it depends on (`--json` for programs). `acme openapi` and `acme mcp-manifest` always print the full contract.

With no settings the server keeps its data in SQLite under `./data`. For PostgreSQL set `DATABASE_URL=postgres://…`; nothing else changes. `acme config --env-example > .env.example` writes a documented list of every setting, and `acme doctor` checks an installation step by step.

In another terminal, sign in and call your module. The administrator created on first start holds every permission, including the ones your module declares:

```bash
export API=http://127.0.0.1:8080
TOKEN=$(curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}' \
  | sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p')
curl -sS "$API/api/v1/bookmarks" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"url":"https://www.rust-lang.org/","title":"Rust"}'
curl -sS "$API/api/v1/bookmarks" -H "Authorization: Bearer $TOKEN"
```

Your routes are in the API document at `$API/api/v1/openapi.json` (also `acme openapi`), your tools in `acme mcp-manifest` and at the MCP endpoint, and everything the module declares is listed at `GET /api/v1/kernel/modules`.

## 5. Tests on both databases

Tests get an empty database each from `TestDatabase::run`; `TestApp` builds your module the way the server does and calls it over REST and with a real MCP client. Status codes and methods come from `autoxide_testkit::http`, so tests do not declare `axum` or `http`:

```rust
#[tokio::test]
async fn a_bookmark_can_be_created() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 0xada, &["bookmarks.read", "bookmarks.write"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let answer = app
            .post("/api/v1/bookmarks")
            .token("ada")
            .json(json!({"url": "https://www.rust-lang.org/", "title": "Rust"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED);
    })
    .await
    .unwrap();
}
```

The database is chosen by `TEST_DATABASE_URL`: unset is SQLite, a `postgres://` URL is PostgreSQL. Run every test on both:

```bash
cargo test --workspace
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/postgres \
  cargo test --workspace -- --test-threads=4
```

[`src/tests.rs`](../../examples/external-module/bookmarks/src/tests.rs) of the example shows the tests a module should have: REST and MCP give the same result, permissions are checked, a concurrent write (two requests keeping the same link) lets one through, two tenants never see each other (`leak_check`), the tables follow the rules (`schema_ownership_violations`, `schema_tenancy_violations`), the job and the settings work. [`server/tests/cli.rs`](../../examples/external-module/server/tests/cli.rs) runs the real binary: `migrate up`, `openapi` and `mcp-manifest` include the module. [`check.sh`](../../examples/external-module/check.sh) runs format, lints and both test runs; keep a script like it and run it in CI.

### Fakes of other modules

When your module calls a trait another module publishes, test it against that module's fake instead of copying one. A module ships its fakes in `api::testing` behind the `testing` feature; enable it only for tests:

```toml
[dev-dependencies]
autoxide-ledger = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z", features = ["testing"] }
```

`autoxide_ledger::api::testing::FakeLedger` keeps entries, payments and refunds in memory with the same replay rules as the real ledger. Register `ledger.module()` before your module, read what your module did (`entries()`, `payments()`, `refunds()`, `balance`), and report a payment as collected with `ledger.succeed(&tenant, &payment)` — it writes `ledger.payment_succeeded` to the outbox like the real ledger, so your listener runs once you drain the dispatcher.

The same pattern exists for the other traits modules most often call: `autoxide_notifications::api::testing::FakeNotifier` (keeps what your module sent — `sent()` with the real `dedupe_key` rule, `calls()` with every call, `kinds()` declared) and `autoxide_compliance::api::testing::FakeConsentLedger` (consents in memory with the real "broader key" rule; set them up with `allow` / `deny`, read them back with `state_of` / `records`, make the ledger fail with `set_failing`).

`autoxide_testkit::FakeMailer` keeps the mails your module sends (`sent()`, `to(address)`, `calls()`) with the real `dedupe_key` rule, and `autoxide_address::api::testing::FakeAdministrativeUnits` holds a few provinces and communes (`sample()`, or your own with `province` / `commune` / `expired_commune`) so addresses validate like the real `address` module.

`autoxide_media::api::testing::FakeMedia` is a media library in memory: `add(public)` / `add_with` / `insert` items, `upload(user)` for an item someone uploaded, `set_alt(id, locale, alt)`, `set_ai_image`, `remove`; IDs it does not hold are not returned, like the real `media` module.

`autoxide_catalog::api::testing::FakeCatalog` holds variants (build one with `variant(id, org)` and change what your tests need, then `insert_variant`), a price history per variant (`set_price`, `push_price`, `set_price_history`; current and reference prices follow it like the real catalog), price floors, bundles and display prices, and it needs no registration for sale prices or listing gates (publish `SalePriceSource` / `ListingGate` yourself).

## 6. The rules of the core, checked on your crate

Inside the Autoxide repository, `cargo xtask check` enforces the module rules. For a crate anywhere else, `cargo autoxide check` (installed as in section 1, at the tag you build on) runs the same source rules, and prints how to fix each finding:

```bash
cd /path/to/acme && cargo autoxide check      # every module crate of the repository
cargo autoxide check bookmarks                # one crate
```

It checks: the crate exposes only `pub mod api` and `pub fn module`; `api` does not reach into the crate's internals; routes go through `routes!`; handlers and tools do not touch the database; safety lints are not switched off in `src/`; settings are not read with `std::env::var`; hand-written SQL is built with `autoxide_kernel::database::statement`; every error code and description has a Vietnamese text; entities have `tenant_id`; queries are filtered by tenant; MCP tools pass the caller to the service where REST limits by scope.

What it cannot see lives in the database and is checked by your tests (step 5): the table prefix, no foreign key to another module, `tenant_id` first in every key and index, no data crossing tenants.

## 7. Upgrading to a newer Autoxide

The full walk-through, with the usual compiler errors and their fixes, is in
[Moving your module to a newer Autoxide](upgrading-modules.md). In short:

1. Read `CHANGELOG.md` of the new release: breaking changes for modules are under **Changed** and **Removed**, the Rust items under `### Breaking (Rust)`.
2. Change the tag in your workspace `Cargo.toml` (all three core crates) and build: cargo updates `Cargo.lock` for the core crates. Run your tests on both databases.
3. On each server: `acme migrate up`, then start the new binary — as for the official server ([`docs/DEPLOY.md`](../DEPLOY.md)).

What the core promises: while its version is `0.x`, a breaking change to the module contract comes only in a minor release (`0.17` → `0.18`), never in a patch release; an item that is going away is `#[deprecated]` for at least one minor release first; the module contract only grows by new builder functions of `Manifest` and new registration functions of `StartContext`. From `1.0` the contract follows Semantic Versioning. The full statement is in [`MODULE_GUIDE.md`](../MODULE_GUIDE.md), "Stability of the module contract".

The core crates are not on crates.io yet; until they are, the git tag is the way to depend on them.

## Checklist

- [ ] The module crate exposes only `pub mod api` and `pub fn module`
- [ ] Tables named `<module>_…`, UUIDv7 ids, `tenant_id` first in every key and index, migrations with `down`; event and job tables from `helper_tables`
- [ ] Permissions declared; every handler and tool requires one
- [ ] Logic only in the service; each write records its event in the same transaction
- [ ] Every route documented: summary, permission, every response
- [ ] MCP tools for what agents should be able to do
- [ ] Error codes prefixed with the module name and translated
- [ ] Data about a user deleted on `USER_DELETED`
- [ ] Holding personal data? Implement `Module::dormant` too: register the same export part (`context.personal_data`) and `USER_DELETED` handler (`context.on_user_deleted`), built without your service, so a turned-off module still exports and deletes a person's data (see `modules/notes/src/lib.rs`); keep your retention clean-up running with `context.retention_job` (see `modules/forms/src/lib.rs`), and delete what you keep outside the tenant's database before a tenant is erased with `BeforeTenantErased` (`context.before_tenant_erased`; see `modules/conversations/src/lib.rs`)
- [ ] Settings with a prefix of your own, declared with `Setting`
- [ ] Tests on SQLite and PostgreSQL, including concurrent writes, tenant isolation and the table rules
- [ ] `cargo autoxide check` reports no violations
