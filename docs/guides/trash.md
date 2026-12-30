# The trash: soft delete in a module

Read when: making deletion of a module's record undoable (trash, restore, delete for good, daily purge).

Reference implementation: the sample module `notes` (`modules/notes`); `files` uses it too.

## What the kernel does

- **Reads hide trashed rows** (`find`, `one`, `all`, `count`, `exists`, `page`, `select`, `with`, joins, subqueries).
  Ask explicitly: `.only_deleted()` (trash list) or `.with_deleted()` (personal-data export).
- **`update`** changes live rows only (same opt-ins). **`delete`** removes matching rows for good, trashed or not —
  erasing a person empties their trash too.
- `tx.trash::<R>(by)` sets `deleted_at` / `deleted_by`; `tx.restore::<R>()` brings rows back; `tx.purge::<R>()`
  deletes trashed rows. Each matches only rows in the right state, so two racing requests cannot both succeed.
- A **daily job** purges rows trashed longer than `AUTOXIDE_TRASH_RETENTION_DAYS`, calling the module's own purge in
  each row's tenant (events, stored files and quotas handled as a manual purge). A call that fails is repeated with
  fewer rows, so a row that cannot be purged does not hold back the others for good.
- **Unique values** belong to live rows only; restoring a row whose value was taken meanwhile is a unique violation
  the module reports (`notes.title_taken`).
- Export, backup and copy carry trashed rows like any other, `deleted_at` included.

## Steps

| Step | What | `notes` reference |
| --- | --- | --- |
| 1. Migration | `Table::soft_delete()` (nullable `deleted_at`, `deleted_by`); `.live_only()` on list and unique indexes; one `.trashed_only()` index for the trash list and purge; `HelperTable::Jobs` if the module has no job queue | `src/migration/m0001_create_note.rs` (table, `HelperTable::Jobs`, `soft_delete`) (indexes included) |
| 2. Record | `#[record(…, soft_delete)]` with `deleted_at: Option<Timestamp>`, `deleted_by: Option<Uuid>` | `src/entity.rs` |
| 3. Service | `tx.trash` (0 rows → 404), `tx.restore`, `tx.purge` in the write transaction; trash list with `.only_deleted()`, filtered with `principal.scope(…)` | `src/service.rs` |
| 4. Purge job | `impl autoxide_kernel::db::trash::Purge` (re-check in the transaction that each row is still trashed before `trashed_before`); `.schedules([Trash::schedule(…)])` and `.cross_tenant([…])` in `manifest`; `context.job(trash.purge_job::<R>(…))` in `start` | `src/service.rs`, `src/lib.rs` |
| 5. API | the endpoints below; `Trash::trashed(deleted_at, deleted_by)` builds the `trash` part with `purge_after` | `src/http.rs` |

Safety nets: the derive refuses `soft_delete` without both fields and `deleted_at` without `soft_delete`; at startup
the kernel refuses a record of a trash table that does not declare it.

Service rules: check permissions on a trashed row as for editing it, but by scope only (`scope`, `require_at`,
`require_write_at`), never by share (`scope_on`, `require_on`): the owner cannot end a share of a deleted record, so
people it was shared with lose it until it is restored, and masking ignores the share too; record an event per step (`notes.note_deleted`,
`notes.note_restored`, `notes.note_purged`, kept by the audit log). `notes` and `files` keep counting a trashed row
against quotas until purged, so restoring needs no new reservation and cannot overshoot.

## Endpoints (same in every module)

| Endpoint | Tool | Permission |
| --- | --- | --- |
| `DELETE /api/v1/<module>/{id}` — to the trash | `delete_<record>` | as for changing it |
| `GET /api/v1/<module>/trash` — `Page` of `{ "<record>": …, "trash": { deleted_at, deleted_by, purge_after } }` | `list_trashed_<records>` | as for reading it, shares not counted |
| `POST /api/v1/<module>/{id}/restore` | `restore_<record>` | as for changing it, shares not counted |
| `DELETE /api/v1/<module>/trash/{id}` — for good | `purge_<record>` | as for changing it, shares not counted |

## Personal data

Trashed rows are still personal data: include them in the export (with `deleted_at`); deleting an account deletes
them (`delete` matches trashed rows) and clears their id in `deleted_by` of other people's rows. See `export_notes` and `forget_user` in
[`modules/notes/src/service/privacy.rs`](../../modules/notes/src/service/privacy.rs).
