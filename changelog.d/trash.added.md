- Kernel: a shared trash (soft delete) for every module. A record declares `#[record(…, soft_delete)]` (columns from
  `Table::soft_delete()`); every read hides trashed rows unless it asks with `only_deleted()` / `with_deleted()`;
  `Tx::trash`, `Tx::restore` and `Tx::purge` move rows in and out; `Index::live_only()` keeps unique values for live
  rows only, on SQLite and PostgreSQL, and tenant split / merge compare them on live rows. A daily job purges rows
  trashed longer than `AUTOXIDE_TRASH_RETENTION_DAYS` (30 by default) through the module's own purge. Guide:
  `docs/guides/trash.md`.
- Module `notes`: deleting a note moves it to the trash; `GET /api/v1/notes/trash`, `POST /api/v1/notes/{id}/restore`
  and `DELETE /api/v1/notes/trash/{id}`, with the MCP tools `notes.list_trashed_notes`, `notes.restore_note` and
  `notes.purge_note`, and the events `notes.note_restored` and `notes.note_purged`.
- Module `files`: the same trash: `GET /api/v1/files/trash`, `POST /api/v1/files/{id}/restore`,
  `DELETE /api/v1/files/trash/{id}`, the tools `files.list_trashed_files`, `files.restore_file` and
  `files.purge_file`, and the events `files.file_restored` and `files.file_purged`.
