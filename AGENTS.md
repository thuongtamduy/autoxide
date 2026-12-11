# AGENTS.md

Rules for AI coding agents (Codex, Cursor, Copilot, Claude Code, …) and for people working with them in this
repository. Short on purpose: the full rules for the project's own agents are in [`CLAUDE.md`](CLAUDE.md)
(Vietnamese, internal). If something here and there disagree, the stricter one wins; ask the maintainers.

## What this is

Autoxide is a Rust backend core: REST + OpenAPI, an MCP endpoint for AI agents, and eleven foundation modules
(`auth`, `organizations`, `address`, `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications`,
`privacy` and the sample module `notes`). It runs on **SQLite and PostgreSQL** (both, always). The core stays neutral: no business
concept of one industry (orders, stock, patients) goes into it; you write that as a module of your own. The core
calls no AI provider: being agent-friendly means MCP + OpenAPI for agents to call in.

## First steps

```bash
cargo xtask doctor                      # is this machine ready? (read-only)
cargo run -p autoxide -- demo           # a running server with an admin password on screen
./gate.sh --quick                       # the definition of "done" before every commit
```

- What to read: [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md), [`docs/STACK.md`](docs/STACK.md) (what is used and why),
  [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md) (writing a module), [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md).
- A compiler error you do not understand: [`docs/guides/rust-errors.md`](docs/guides/rust-errors.md) covers the nine most common ones.
- Do not guess a library's API from memory: the libraries here are newer than most models know. Read the
  pinned version's docs, then let `cargo check` confirm.

## Rules that decide most reviews

1. **Both databases.** Anything that touches the database (migration, query, test) must work on SQLite and
   PostgreSQL. Never skip a test for one of them. Locally, run the tests you touch on SQLite and let
   CI of the `develop` → `main` pull request run them on PostgreSQL; nothing
   reaches `main` before CI is green.
2. **Layers.** A handler only reads input, calls a service and returns an envelope; logic lives in the service
   layer. REST, MCP tools and GraphQL (which runs the REST handlers) call the same service.
3. **Modules own their tables.** No reading, writing or joining another module's tables, no foreign key across
   modules (keep the id only). Call another module through the trait it publishes in `api`.
4. **Permissions, not role names.** `principal.require(&NOTES_WRITE)?`. Tables of a tenant carry `tenant_id` and
   every query goes through `.scoped(&tenant)`.
5. **Data.** UUIDv7 ids made in the application; money as integer minor units plus a currency code; times in UTC;
   `read()` may be a lagging replica: data a write depends on (`If-Match`, a state change, a job deciding it is done) is
   read with `read_latest()` or inside the write transaction (test with `TestDatabase::freeze_reads`);
   a released migration is never edited (add a new one, with `down`); new migrations implement
   `autoxide_kernel::migration::Migration` and record steps in a `Plan` (not `MigrationTrait` / `SchemaManager`). In `0.x` nothing is kept compatible (API,
   Rust contracts, unreleased migrations, setting names): `api-diff`, `semver` and `migration-safety` only warn. From
   the first stable major version (`1.x`) they block (a migration then expands now and contracts in a later release).
   The policy is in [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md).
6. **No `unsafe`, no `unwrap()` / `expect()` / `panic!`** outside tests: return an error. One error type
   (`autoxide_kernel::error::Error`); the error `code` is stable and is also the i18n key.
7. **Responses** have three shapes only: `Data<T>`, `Page<T>` (every list, keyset pagination) and `Problem`
   (RFC 9457). Every route is documented in OpenAPI (a `///` summary and a description for each response).
8. **Config** goes through `Setting` and `ConfigReader`, never `std::env::var`. Never commit secrets; never log
   secrets, tokens, passwords or request bodies.
9. **Tests** for every change, in `tests/integration/` with a `mod` line in `main.rs` (no stray `tests/<name>.rs`).
   Database tests get their database from `TestDatabase::run`, apps from `TestApp::builder`.
10. **Scope: the core and the eleven foundation modules.** No business modules or provider connectors in this
    repository; the list of modules is closed and only the maintainers add one. Work is assigned by the maintainers; the
    internal task list is not kept on `main`. A module of your own lives in your own repository (see the last section).
11. **Vietnamese law.** Features about e-commerce, personal data, tax, invoices or payments follow the regulations in
    force; rules that change (rates, deadlines, document lists) are data with an effective date, never hard-coded; write the
    legal basis in `docs/DECISIONS.md`. Agents decide without waiting for a lawyer: research the latest version from
    primary sources (official gazette, amending and replacing texts), label the result "AI-reviewed <date>" with the sources read.
12. **A red gate is fixed in the code**, never by loosening a lint or skipping a test. When `cargo xtask check`
    reports a violation it prints a `how to fix:` line.
13. **Keep the kernel clean.** When you change how something is done, remove the old way in the same change: no
    two parallel paths, no dead code, no temporary bridges. What cannot go yet is listed in an `xtask/` baseline
    (which may only shrink) with the reason written on that line or in a comment.

## Before you push

- `./gate.sh --quick` is green, and `cargo xtask regen --check` after changing the API or settings
  (`cargo xtask regen` rewrites the generated files: `docs/openapi.json`, `.env.example`, the SDK).
- A change users can see gets a fragment `changelog.d/<name>.<section>.md`; do not edit `CHANGELOG.md`.
- Docs for outsiders are English only, written for AI agents to read: short, structured, no repetition, one source per
  fact (link to it elsewhere). The one exception is `README.vi.md`, the Vietnamese twin of `README.md`: change both in the
  same commit.
- A long-lived choice (a library, a convention, an exception to a rule) is recorded in `docs/DECISIONS.md`, under its
  topic, editing the entry in place (the file keeps only what is in force; git keeps the history).

## Writing your own module

Start from [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md) and `cargo xtask new-module`. A module outside this
repository: [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md#a-module-in-its-own-repository) — `cargo autoxide new <module>` creates
it and `cargo autoxide check` checks it with the same rules as above (`crates/cli`, installed with `cargo install`).
