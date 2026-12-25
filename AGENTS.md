# AGENTS.md

Rules for AI coding agents (Codex, Cursor, Copilot, Claude Code, …) and the people working with them. The full rules
for the project's own agents are in [`CLAUDE.md`](CLAUDE.md) (Vietnamese, internal); if the two disagree, the stricter
one wins — ask the maintainers.

## What this is

A Rust backend core: REST + OpenAPI, an MCP endpoint for AI agents, and eleven foundation modules (`auth`,
`organizations`, `address`, `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications`, `privacy`, sample
`notes`), on **SQLite and PostgreSQL, always both**. The core is business-neutral (orders, stock, patients… belong in
your own module) and calls no AI provider: agent-friendly means MCP + OpenAPI for agents to call in.

## First steps

```bash
cargo xtask doctor                      # is this machine ready? (read-only)
cargo run -p autoxide -- demo           # a running server with an admin password on screen
./gate.sh --quick                       # the definition of "done" before every commit
```

Read [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md), [`docs/STACK.md`](docs/STACK.md),
[`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md), [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md). The pinned
libraries are newer than most models know: read the pinned version's docs, never guess an API, let the
compiler confirm. While editing, run `cargo clippy -p <crate> --all-targets -- -D warnings` (no `cargo check` before
it): with `--all-targets` it reuses what a `--workspace` build compiled.

## Rules that decide most reviews

1. **Both databases.** Anything that touches the database (migrations, queries, tests, CLI commands…) works on SQLite
   and PostgreSQL; never skip a test for one. Locally run
   the tests you touch on SQLite; CI of the `develop` → `main` pull request runs PostgreSQL, and nothing reaches `main`
   before it is green.
2. **Layers.** A handler only reads input, calls a service and returns an envelope; logic lives in the service layer.
   REST, MCP tools and GraphQL (which runs the REST handlers) share the service.
3. **Modules own their tables.** No reading, writing or joining another module's tables, no cross-module foreign key
   (keep the id). Call another module through the trait it publishes in `api`.
4. **Permissions, not role names:** `principal.require(&NOTES_WRITE)?`. Tenant tables carry `tenant_id`; every query
   goes through `.scoped(&tenant)`.
5. **Data.** UUIDv7 ids made in the application; money as integer minor units plus a currency code; times in UTC.
   `read()` may lag: data a write depends on (`If-Match`, a state change, a job deciding it is done) is read with
   `read_latest()` or inside the write transaction (test with `TestDatabase::freeze_reads`). Migrations implement
   `autoxide_kernel::migration::Migration` with a `Plan` (not `MigrationTrait` / `SchemaManager`), have a `down`, and
   are never edited once released (add a new one).
6. **Compatibility.** In `0.x` nothing is kept compatible (API, Rust contracts, unreleased migrations, setting names):
   `api-diff`, `semver`, `migration-safety` only warn; from `1.x` they block and migrations expand-then-contract
   ([`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md)).
7. **No `unsafe`, no `unwrap()` / `expect()` / `panic!`** outside tests: return an error. One error type
   (`autoxide_kernel::error::Error`); its `code` is stable and is the i18n key.
8. **Responses** have three shapes only: `Data<T>`, `Page<T>` (every list, keyset pagination), `Problem` (RFC 9457).
   Every route is in OpenAPI (a `///` summary and a description per response).
9. **Config** through `Setting` and `ConfigReader`, never `std::env::var`. Never commit secrets; never log secrets,
   tokens, passwords or request bodies.
10. **Tests** for every change: unit tests in `#[cfg(test)] mod tests`, integration tests in `tests/integration/` with a
    `mod` line in `main.rs` (no stray `tests/<name>.rs`); databases from `TestDatabase::run`, apps from
    `TestApp::builder`.
11. **Scope: the core and the eleven foundation modules.** No business modules or provider connectors here; the module
    list is closed and only maintainers add one. Work is assigned by the maintainers; no roadmap or task list is kept in
    the repository. Your own module lives in your own repository (last section).
12. **Vietnamese law.** E-commerce, personal data, cybersecurity, verification of accounts that post content, tax,
    invoices, payments and intellectual property follow the regulations in force; changing rules (rates, deadlines,
    document lists) are data with an effective date; the legal basis goes in `docs/DECISIONS.md`. The core never holds
    buyers' money (it goes through a licensed partner), and no feature helps evade the law. Agents decide without
    waiting for a lawyer: read the latest primary sources (official gazette, amending and replacing texts) and label
    the result "AI-reviewed <date>" with the sources.
13. **A red gate is fixed in the code**, never by loosening a lint or skipping a test; `cargo xtask check` prints a
    `how to fix:` line.
14. **Keep the kernel clean.** Changing how something is done removes the old way in the same change: no parallel paths,
    dead code or temporary bridges. What cannot go yet is in an `xtask/` baseline (shrink only) with the reason.
15. **Six things every module covers**, or its docs say why it does not need one: MCP tools, AI (each user-entered field
    declares whether content scanning may read it; ready to use once a tenant turns AI on, and the module works fully
    while it is off; the core itself calls no AI provider), notifications, file import
    and export, global search, overview figures. Details: `docs/MODULE_GUIDE.md`, "What every module covers".

## Before you push

- `./gate.sh --quick` is green; after changing the API or settings, `cargo xtask regen` (rewrites `docs/openapi.json`,
  `.env.example`, the SDK) and `cargo xtask regen --check`.
- A user-visible change gets `changelog.d/<name>.<section>.md`; do not edit `CHANGELOG.md`.
- Docs for outsiders are English only, for AI agents to read: short, structured, no repetition, one source per fact
  (link elsewhere). Only exception: `README.vi.md`, the Vietnamese twin of `README.md` — change both in the same commit.
- A long-lived choice (library, convention, exception to a rule) goes in `docs/DECISIONS.md` under its topic, edited in
  place (only what is in force; git keeps history).

## Writing your own module

[`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md) and `cargo xtask new-module`. Outside this repository:
[`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md#a-module-in-its-own-repository) — `cargo autoxide new <module>` creates it,
`cargo autoxide check` checks it with the same rules (`crates/cli`, `cargo install`). Rust API reference (rustdoc of the
kernel, test kit and `autoxide`): <https://thuongtamduy.com/autoxide/latest/api/autoxide_kernel/>.
