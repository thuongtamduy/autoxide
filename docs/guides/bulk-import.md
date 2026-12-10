# Bulk import: CSV and Excel files

Bring many records in at once — a tenant moving over from another system, a price list, a list of contacts — from
a CSV or Excel (`.xlsx`) file. Every module can offer it the same way: it declares an **importer** (the columns it
reads and the permission it needs), and the core does the rest: keeping the file, reading it row by row in the
background, checking every row, writing in batches, the progress, cancelling, and the errors of each row.

Vietnamese: [`bulk-import.vi.md`](bulk-import.vi.md).

> **Before you start: you need a module with an importer.** The core reads the files, but the importers come from
> modules. None of the official modules of the release binary and image declares one yet, so on a standard server
> `GET /api/v1/kernel/imports/importers` answers `"data": []`. The examples below use the importer `notes.notes` of
> the sample module `notes`, which is not registered by default. To try them, build from source
> ([`BUILD-FROM-SOURCE.md`](../BUILD-FROM-SOURCE.md)) with `notes` registered: add
> `Box::new(autoxide_notes::module())` at the end of `all()` in `crates/app/src/modules.rs`, and move
> `autoxide-notes.workspace = true` in `crates/app/Cargo.toml` from `[dev-dependencies]` to `[dependencies]`. Your own
> module offers an importer the same way: see [Offer an importer in a module](#offer-an-importer-in-a-module-for-developers).

## How an import runs

1. You send the file with the importer's key. Nothing is written yet: the server keeps the file and answers `201`
   with the import, `queued`.
2. A background job counts the rows and checks the header, then reads the file row by row. Each row is checked
   first against the declared column types, then by the module exactly as its own endpoint checks it (your
   permission at the row's organization unit, unique values, plan limits). Valid rows are written in batches of
   500, each batch in one short transaction together with the import's progress.
3. The import ends `succeeded` (every row was read; some may have failed) or `failed` (the file could not be read,
   a required column is missing, the file has too many rows). The file is deleted as soon as the import ends.

With `dry_run=true` the rows are checked and their errors reported, but nothing is written: check a file first,
fix it, then import it for real.

A server that stops during an import goes on after the last batch that was saved: no row is written twice. A
batch the module refuses because of one row (a duplicate, a row outside your scope) is written again one row at a
time, so only that row fails.

Files: CSV in UTF-8 (with or without a BOM, as Excel's "CSV UTF-8" saves it), cells separated by `,` or `;`, the
column names in the first row; or `.xlsx`, the first sheet, names in the first non-empty row. Empty rows are skipped.
Limits (settings of the server): `AUTOXIDE_IMPORT_MAX_BYTES` (20 MiB), `AUTOXIDE_IMPORT_MAX_ROWS` (100 000 rows),
`AUTOXIDE_IMPORT_MAX_ERRORS` (10 000 row errors kept). Imports and their errors are deleted after
`AUTOXIDE_IMPORT_RETENTION_DAYS` (30 days).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Which importers you may run

Any signed-in user lists the importers whose permission they hold, each with the columns it reads (`name`,
`type`, `required`, `max_length`, `description`):

<!-- example: list-importers -->
```bash
curl -sS "$API/api/v1/kernel/imports/importers" -H "Authorization: Bearer $TOKEN"
```

Column types: `text`, `integer` (a whole number; amounts of money are whole numbers of the smallest unit),
`boolean` (`true` / `false`, also `1` / `0`, `yes` / `no`), `date` (`YYYY-MM-DD`; an Excel date cell is read as
one), `timestamp` (RFC 3339, `2026-12-10T08:30:00Z`) and `uuid`. Download a CSV template with the header line:

```bash
curl -sS "$API/api/v1/kernel/imports/importers/notes.notes/template" -H "Authorization: Bearer $TOKEN" -o notes.csv
```

Or write a small file by hand to try with (`org_id` left empty: your only organization unit):

```bash
printf 'title,body,org_id\nFirst note,Imported from a file,\nSecond note,,\n' > notes.csv
```

## Start an import

Send the raw file as the body (not a multipart form). `importer` is required; `dry_run`, `name` (kept for your
reference), `format` (`csv` or `xlsx`, found from the content when left out) and `mapping` are optional:

```bash
curl -sS -X POST "$API/api/v1/kernel/imports?importer=notes.notes&dry_run=true&name=notes.csv" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  -H 'Content-Type: text/csv' --data-binary @notes.csv
```

A file you already uploaded with the `files` module (`POST /api/v1/files/uploads`, then `complete`) is imported by
its id, with no body. It is read only if you may download it yourself (your own file, or `files.manage`), and a file
not yet cleared by the virus scan is refused:

```bash
curl -sS -X POST "$API/api/v1/kernel/imports?importer=notes.notes&file_id=$FILE" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
```

A header matches the column of the same name, in any letter case. When your file names its columns differently,
`mapping` is a JSON object from your headers to the importer's columns, URL-encoded:
`mapping={"Note title":"title","Text":"body"}`. A mapping naming a column the importer does not have answers `422`.

Refusals before anything is kept: `403` `permission_denied` without the importer's permission, `404`
`import_importer_not_found` for an importer no installed module offers, `413` `import_too_large`, `422` for an
empty file or an invalid parameter. Send the same `Idempotency-Key` again after a network failure: you get the same
import, not a second one.

## Follow it and read the errors

```bash
curl -sS "$API/api/v1/kernel/imports/$IMPORT" -H "Authorization: Bearer $TOKEN"
```

`status` is `queued`, `running`, `succeeded`, `failed` or `cancelled`; `total_rows`, `rows_read`, `rows_valid`,
`rows_failed` and `rows_written` show the progress; `error` (`code`, `message`) says why a whole import failed, e.g.
`import_missing_columns`, `import_too_many_rows`, `import_unreadable_file`.

The errors, in row order — `row` is the row in the file (the header is row 1), `column` the importer's column
(`null` when the whole row was refused), `code` and `message` what to fix:

```bash
curl -sS "$API/api/v1/kernel/imports/$IMPORT/errors" -H "Authorization: Bearer $TOKEN"
curl -sS "$API/api/v1/kernel/imports/$IMPORT/errors/download" -H "Authorization: Bearer $TOKEN" -o errors.csv
```

The CSV has the columns `row`, `column`, `code`, `message`. A cell that a spreadsheet would run as a formula (it
starts with `=`, `+`, `-`, `@`, a tab or a carriage return) gets a `'` in front.

## List and cancel

You see your own imports; with `kernel.imports.manage` every import of your tenant. Nobody sees the imports of
another tenant.

<!-- example: list-imports -->
```bash
curl -sS "$API/api/v1/kernel/imports" -H "Authorization: Bearer $TOKEN"
```

Cancel an import that has not ended: it stops before its next batch. Rows already written stay; the file is
deleted. Cancelling an import that ended answers `409` `import_not_cancellable`.

```bash
curl -sS -X POST "$API/api/v1/kernel/imports/$IMPORT/cancel" -H "Authorization: Bearer $TOKEN"
```

Starting, finishing and cancelling an import record the events `kernel.import_created`, `kernel.import_finished`
and `kernel.import_cancelled`, which the audit log keeps.

## From an AI agent (MCP)

The same service, the same checks: `kernel.list_importers`, `kernel.create_import` (a CSV file as text in
`content`, any file in base64 in `content_base64` within the MCP request size limit, or an uploaded file by
`file_id`), `kernel.get_import`,
`kernel.list_imports`, `kernel.list_import_errors` and `kernel.cancel_import`.

## Offer an importer in a module (for developers)

Declare the importer in the manifest, and register what checks and writes a row at `start`. The sample module
`notes` does exactly this (`modules/notes/src/import.rs`):

```rust
use autoxide_kernel::unstable::imports::{
    ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};

const COLUMNS: [ImportColumn; 3] = [
    ImportColumn::text("title", "Title of the note, unique among your notes.").required().max_length(200),
    ImportColumn::text("body", "Text of the note.").max_length(10_000),
    ImportColumn::new("org_id", ColumnKind::Uuid, "Organization unit of the note."),
];

pub(crate) const NOTES_IMPORT: Importer =
    Importer::new("notes.notes", "Notes, one per row.", NOTES_WRITE, &COLUMNS);

// In `manifest`:  .importers([NOTES_IMPORT])
// In `start`:     context.import_handler(&NOTES_IMPORT, Arc::new(NotesImport(service.clone())))?;

struct NotesImport(Arc<NoteService>);

#[autoxide_kernel::async_trait]
impl ImportHandler for NotesImport {
    type Row = PreparedNote;

    // One row, already typed: run the same checks as the endpoint, report every problem at once.
    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<PreparedNote, Error> {
        let input = NewNote { title: row.text("title").unwrap_or_default().to_owned(), /* … */ };
        let note = prepare(context.tenant(), context.principal(), input, Uuid::now_v7())?; // lengths, unit
        // … then the caller's write permission at the note's unit, and a title not taken yet.
        Ok(note)
    }

    // Before the transaction: reserve quota for the batch under its stable name.
    async fn before_write(&self, context: &ImportContext, batch: &ImportBatch, rows: &[PreparedNote])
        -> Result<(), Error> { /* reserve(rows.len(), batch.reference()) */ Ok(()) }

    // In the kernel's write transaction: the same function the endpoint uses (row, event, checks).
    async fn write(&self, context: &ImportContext, transaction: &TenantTx, rows: Vec<PreparedNote>)
        -> Result<(), Error> {
        for note in rows {
            self.0.insert_in(transaction, context.tenant(), context.principal(), note).await?;
        }
        Ok(())
    }

    // After it: confirm the reservation if it committed, release it if not.
    async fn after_write(&self, context: &ImportContext, batch: &ImportBatch, committed: bool)
        -> Result<(), Error> { Ok(()) }
}
```

- The key is `<module>.<kind>`; the permission is one of the module's own; columns are lowercase names. A wrong
  declaration stops the server at startup.
- `check` runs outside any transaction; return `Error::validation` with one `FieldError` per column (the field is
  the column name), or any other error for the whole row. A server error (5xx) makes the job try again later.
- `write` must not commit the transaction and must not call the network. Write through the same service functions
  as the module's endpoints, so an import can do nothing the endpoint cannot.
- `context.principal()` is the person who started the import, with the permissions they had then; check the
  permission at the row's unit again inside `write`, as the endpoint does.
- `ImportBatch::reference()` stays the same when a stopped import tries the batch again: use it as the reference of
  a quota reservation, so a retry does not reserve twice.
