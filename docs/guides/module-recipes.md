# Module recipes

Short steps to grow a module one part at a time, from the [first module](first-module.md). Each recipe points to real
code in this repository that the gate builds and tests: copy the shape from there. The rules behind them are in
[`docs/MODULE_GUIDE.md`](../MODULE_GUIDE.md) and `CLAUDE.md`.

Vietnamese: [`module-recipes.vi.md`](module-recipes.vi.md).

## Add a table or a field

1. A record: `#[derive(Record)]` struct with `id` (UUIDv7) and `tenant_id`, listed in `Manifest::records` —
   [`modules/notes/src/entity.rs`](../../modules/notes/src/entity.rs).
2. A migration with `up` and `down`, table named `<module>_…`, listed in `Manifest::migrations` —
   [`modules/notes/src/migration/m0001_create_note.rs`](../../modules/notes/src/migration/m0001_create_note.rs).
3. A new field after a release is a NEW migration `m0002_…` (never edit a released one); add the column nullable or
   with a default: `plan.alter_table(Alter::table("<table>").add_column(schema::uuid_null("<column>")))`.
4. Read and write through `tenant.db()` in the service, never in the handler.

## Add a list

1. Service: `tenant.db().read().find::<T>().filter(…).page(T::ID, &page)` — `NoteService::list` in
   [`modules/notes/src/service.rs`](../../modules/notes/src/service.rs). The sort column needs a matching index.
2. Handler: take `Query<PageQuery>`, return `Page<T>` (every list is a page) — `list_notes` in
   [`modules/notes/src/http.rs`](../../modules/notes/src/http.rs).
3. Guide for callers: [pagination.md](pagination.md).

## Add a permission

1. Declare `Permission::new("<module>.<action>", "…")` and list it in `Manifest::permissions` —
   [`modules/notes/src/permissions.rs`](../../modules/notes/src/permissions.rs).
2. In the handler take `principal: Principal`, call `principal.require(&PERMISSION)?`, and write
   `permission = "<module>.<action>"` in `#[endpoint(…)]` instead of `public`.
3. Check by permission, never by role name.

## Add a background job

1. A `JobHandler` (safe to run twice: jobs are retried) registered in `start` with
   `context.job(JobRegistration::new(NAME, handler))`; a repeating one also in `Manifest::schedules` —
   `purge::PURGE` in [`modules/notifications/src/lib.rs`](../../modules/notifications/src/lib.rs).
2. Queue it from the service when work can wait, so the request answers fast. A module in its own repository:
   [`examples/external-module/bookmarks/src/retention.rs`](../../examples/external-module/bookmarks/src/retention.rs).

## Add an MCP tool

1. `Tool::new(…)` with the same permission as the REST endpoint, calling the same service method (no logic of its
   own), registered with `context.tools(…)` — [`modules/notes/src/tools.rs`](../../modules/notes/src/tools.rs).
2. A tool that lists uses the same `limit` / `cursor` parameters and returns `pagination` like REST.
3. Run `cargo xtask regen` so `docs/mcp-tools.json` and `docs/openapi.json` follow the code.

## After each recipe

Write a test next to the change (`TestDatabase::run`, or `TestApp::builder` for HTTP and MCP — see the template's
`src/tests.rs`), add Vietnamese text for every new error `code` in `locales/vi.json`, and run `./gate.sh --quick`.
