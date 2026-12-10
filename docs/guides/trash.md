# The trash: soft delete in a module

Deleting a record usually should not be final: the user wants an undo, an admin wants to restore what a colleague
removed by mistake. The kernel gives every module one way to do it: a table declares a **trash**, deleting moves a
row into it, the row can be restored, deleted for good by hand, or purged by a daily job after a retention period.
The sample module `notes` uses it end to end (`modules/notes`), and so does `files`.

Vietnamese: [`trash.vi.md`](trash.vi.md).

## What the kernel does

- **Reads hide trashed rows.** On a table with a trash, `find`, `one`, `all`, `count`, `exists`, `page`, `select`,
  `with`, joins and subqueries see live rows only. A module asks for the trash explicitly:
  `find::<R>().only_deleted()` (the trash list) or `.with_deleted()` (a personal-data export).
- **`update` changes live rows only** (`.only_deleted()` / `.with_deleted()` to change others).
- **`delete` removes every matching row for good, trashed or not**: erasing a person's data empties their trash too.
- `tx.trash::<R>(by)` moves live rows to the trash (`deleted_at` = now, `deleted_by` = `by`), `tx.restore::<R>()`
  brings trashed rows back, `tx.purge::<R>()` deletes trashed rows for good. Each matches only rows in the right state,
  so two requests racing on the same row cannot both succeed.
- A **daily purge job** deletes rows trashed longer than `AUTOXIDE_TRASH_RETENTION_DAYS` (30 by default, 1 to 3650).
  It finds the rows of every tenant on each database, then calls the module's own purge in the tenant of each row,
  so events, files in storage and quotas are handled exactly as a manual "delete for good".
- **Unique values** belong to live rows only: a trashed note does not keep its title. Restoring a row whose value a
  live row took meanwhile is a unique violation the module reports (`notes.title_taken`). Splitting and merging tenants
  compare these indexes on live rows only too.
- Tenant export, backup, copy, split and merge carry trashed rows like any other row, `deleted_at` included.

## Turning it on in a module

**1. Migration.** Add the two columns and make the indexes of lists and unique values cover live rows only; add one
index for the trash list (and the purge job):

```rust
plan.create_table(
    Table::new("notes_note")
        // … the other columns …
        .soft_delete(), // `deleted_at`, `deleted_by`, both nullable
);
plan.create_index(
    Index::unique("notes_note_owner_title_unique")
        .on("notes_note", ["tenant_id", "owner_id", "title"])
        .live_only(), // WHERE "deleted_at" IS NULL, on both databases
);
plan.create_index(
    Index::new("notes_note_trash_idx")
        .on("notes_note", ["tenant_id", "id", "deleted_at"])
        .trashed_only(),
);
```

Add `HelperTable::Jobs` to the module's helper tables if it has no job queue yet: the purge job runs on it.

**2. Record.** Declare `soft_delete` and the two fields:

```rust
#[derive(Record, Clone, Debug)]
#[record(table = "notes_note", scope = tenant, soft_delete)]
pub(crate) struct Note {
    // … the other fields …
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}
```

The derive refuses `soft_delete` without both fields, and a `deleted_at` field without `soft_delete`; at startup the
kernel refuses a record of a table with a trash that does not declare it — so no code path reads trashed rows as live
by mistake.

**3. Service.** Delete moves to the trash; restore and purge read the trash in the write transaction:

```rust
let trashed = tx.trash::<Note>(actor.user_id).filter(Note::ID.eq(id)).exec().await?;
if trashed == 0 { /* already gone: 404 */ }

let restored = tx.restore::<Note>().filter(Note::ID.eq(id)).returning().await?;
let purged = tx.purge::<Note>().filter(Note::ID.eq(id)).exec().await?;
let page = tenant.db().read().find::<Note>().only_deleted().filter(scope).page(Note::ID, page).await?;
```

Check permissions on the trashed row as for editing it, record an event for each step (the audit log receives them:
`notes.note_deleted`, `notes.note_restored`, `notes.note_purged`), and decide what a trashed row means for your
quotas. Both `notes` and `files` keep counting a trashed row until it is purged (a trashed file's content still
occupies storage): restoring then never exceeds a quota and needs no new reservation, so two restores at once cannot
skew the books; purging frees the slot.

**4. Purge job.** Implement `autoxide_kernel::db::trash::Purge` (delete the given rows for good, re-checking inside the
write transaction that each is still trashed before `trashed_before`), then wire the kernel's job:

```rust
// manifest
.schedules([Trash::schedule("notes.purge_trash")])
.cross_tenant([PURGE_TRASH_REASON]) // CrossTenant::new("notes.purge_trash", "…why…")

// start
let trash: Trash = context.kernel()?;
context.job(trash.purge_job::<Note>("notes.purge_trash", PURGE_TRASH_REASON, service.clone()))?;
```

**5. API.** The same endpoints in every module, next to the record's own:

| Endpoint | Tool | Permission |
| --- | --- | --- |
| `DELETE /api/v1/<module>/{id}` — moves to the trash | `delete_<record>` | as for changing the record |
| `GET /api/v1/<module>/trash` — `Page` of `{ "<record>": …, "trash": { deleted_at, deleted_by, purge_after } }` | `list_trashed_<records>` | as for reading it |
| `POST /api/v1/<module>/{id}/restore` | `restore_<record>` | as for changing it |
| `DELETE /api/v1/<module>/trash/{id}` — deletes for good | `purge_<record>` | as for changing it |

`Trash::trashed(deleted_at, deleted_by)` builds the `trash` part (the `Trashed` schema), with `purge_after` computed
from the retention period.

## Personal data

A trashed row is still data the installation keeps about a person: the personal-data export includes it (with
`deleted_at`), and deleting an account deletes it for good (`delete` matches trashed rows). See
[`modules/notes/src/service.rs`](../../modules/notes/src/service.rs) (`export_notes`, `forget_user`).
