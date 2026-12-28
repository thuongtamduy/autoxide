# Module recipes

One change at a time to a module made with `cargo autoxide new` or `cargo xtask new-module`. Each recipe points to
real code that CI builds and tests: copy the shape from there. The rules behind them: [Writing a module](../MODULE_GUIDE.md).

## Add a table or a field

1. A `#[derive(Record)]` struct with `id` (UUIDv7) and `tenant_id`, listed in `Manifest::records` —
   [`modules/notes/src/entity.rs`](../../modules/notes/src/entity.rs).
2. A migration with `up` and `down`, table `<module>_…`, listed in `Manifest::migrations` —
   [`modules/notes/src/migration/m0001_create_note.rs`](../../modules/notes/src/migration/m0001_create_note.rs).
3. A field after a release is a NEW migration `m0002_…`, nullable or with a default:
   `plan.alter_table(Alter::table("<table>").add_column(schema::uuid_null("<column>")))`.
   One operation per `Alter`. A change of type, nullability, primary key or constraint: `plan.rebuild_table(Rebuild::to(
   Table::new("<table>")…))` with the whole new shape, on both databases ([rules](../MODULE_GUIDE.md#rebuilding-a-table)).
4. Read and write through `tenant.db()` in the service, never in the handler.

## Add a list

1. Service: `tenant.db().read().find::<T>().filter(…).page(T::ID, &page)` — `NoteService::list` in
   [`modules/notes/src/service.rs`](../../modules/notes/src/service.rs). The sort column needs a matching index.
2. Handler: take `Query<PageQuery>`, return `Page<T>` — `list_notes` in
   [`modules/notes/src/http.rs`](../../modules/notes/src/http.rs). Callers: [OpenAPI conventions](../openapi.json).

## Add a permission

1. `Permission::new("<module>.<action>", "…")` in `Manifest::permissions` —
   [`modules/notes/src/permissions.rs`](../../modules/notes/src/permissions.rs).
2. Handler: `permission = "<module>.<action>"` in `#[endpoint(…)]` instead of `public`, take `principal: Principal`,
   call `principal.require(&PERMISSION)?`.

## Add a background job

1. A `JobHandler` (safe to run twice) registered with `context.job(JobRegistration::new(NAME, handler))`; a
   repeating one also in `Manifest::schedules` —
   [`examples/external-module/bookmarks/src/retention.rs`](../../examples/external-module/bookmarks/src/retention.rs).
2. Queue it from the service when work can wait, so the request answers fast.

## Add an MCP tool

1. `Tool::new(…)` with the REST endpoint's permission, calling the same service method, registered with
   `context.tools(…)` — [`modules/notes/src/tools.rs`](../../modules/notes/src/tools.rs).
2. A list tool takes `PageInput` and returns `Page<T>`.

## Add a trash (soft delete)

[trash.md](trash.md).

## After each recipe

A test next to the change (`TestDatabase::run`, or `TestApp::builder` for REST and MCP), Vietnamese text in
`locales/vi.json` for every new error `code`, then `./check.sh` (own repository) or `cargo xtask regen` and
`./gate.sh --quick` (this repository).
