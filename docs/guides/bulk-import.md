# Bulk import: CSV and Excel files

Read when: loading many records from a CSV or `.xlsx` file, or offering an importer in a module.

A module declares an **importer** (key `<module>.<kind>`, columns, permission); the core keeps the file, reads it in
the background, checks every row, writes in batches and reports progress and row errors. No official module
declares one, so `GET /api/v1/kernel/imports/importers` answers `"data": []` on a standard server. The
examples use `notes.notes` of the sample module `notes`, which is a teaching example that is not in the
`autoxide` binary. To try them, build from source
([`DEPLOY.md`](../DEPLOY.md#building-from-source)) after adding `autoxide_notes::module()` to `all()` of
`crates/app/src/modules.rs` and moving `autoxide-notes` to `[dependencies]` in `crates/app/Cargo.toml`
([`MODULES.md`](../MODULES.md)); no `AUTOXIDE_MODULES` change is needed (the default `official` includes it there).

## Rules

- **Flow:** `POST /api/v1/kernel/imports?importer=…` with the raw file as body (not multipart), or `&file_id=…` for a
  file uploaded with the `files` module (only if you may download it; files not cleared by the virus scan are
  refused). Answers `201`, `queued`; a job then reads the file. `status`: `queued`, `running`, `succeeded` (every row
  read; some may have failed), `failed` (unreadable file, missing required column, too many rows, the starter may
  no longer import; reason in `error`), `cancelled`. The file is deleted when the import ends.
- **Checks per row:** the column types, then the module's own endpoint checks (your permission at the row's unit,
  unique values, the tenant's limits). Valid rows are written in batches of 200, one short transaction each, and the person
  who started the import is checked again before each batch.
- **`dry_run=true`:** check and report errors, write nothing.
- **Crash-safe:** a stopped server resumes after the last saved batch; no row is written twice. A batch refused for
  one row is retried row by row, so only that row fails.
- **Rows that belong together:** when the importer has `grouped_by` (a column, see `GET …/importers`), rows with the same
  value there are one group, e.g. the lines of one document: all are written in one transaction or none is. One bad row
  refuses its whole group: that row has its own error, the others `import_group_refused` naming it. Keep the rows of a
  group next to each other, at most 1000; values are compared as text (`1` and `01` are two groups). The whole file is checked before anything is written: a row without the value
  (`import_group_missing`), a group in two places (`import_group_split`) or too long (`import_group_too_large`) fails the
  import.
- **Files:** CSV in UTF-8 (BOM optional), `,` or `;`, names in the first row; `.xlsx` first sheet, names in the first
  non-empty row. Empty rows skipped. Headers match columns case-insensitively; otherwise pass `mapping`
  (URL-encoded JSON `{"Your header":"column"}`; an unknown column answers `422`).
- **Formulas:** one leading `'` before a formula character (`'=…`, `'+84…`, `'-5`) is taken off, at the start of a cell and after a `;`, a tab or a
  line break in it, in any file: it is the mark
  [bulk export](bulk-export.md) puts there, so an exported file imports with its old values, also saved again as `.xlsx`.
- **Column types:** `text`, `integer` (money in the smallest unit), `boolean` (`true`/`false`, `1`/`0`, `yes`/`no`),
  `date` (`YYYY-MM-DD`, or an Excel date cell), `timestamp` (RFC 3339), `uuid`.
- **Limits:** `AUTOXIDE_IMPORT_MAX_BYTES`, `AUTOXIDE_IMPORT_MAX_ROWS`, `AUTOXIDE_IMPORT_MAX_ERRORS`; imports are
  deleted after `AUTOXIDE_IMPORT_RETENTION_DAYS`, or with the account of the person who started them (errors and kept file
  included; a run in progress stops; written rows stay). The person's data export lists them (`imports`).
- **Refused before anything is kept:** `403 permission_denied`, `404 import_importer_not_found`,
  `413 import_too_large`, `422` (empty file, bad parameter). Resend with the same `Idempotency-Key` after a network
  failure to get the same import.
- **Errors:** `GET …/imports/{id}/errors` (row 1 is the header; `column` is `null` when the whole row was refused) or
  `…/errors/download` as CSV; cells a spreadsheet would run as a formula get a leading `'`. Every `message` (and
  the `error` of a failed import) is in the language of the reader's `Accept-Language`.
- **Visibility:** your own imports; all of the tenant's with `kernel.imports.manage`.
- **The starter is checked again** before each batch: a revoked API key or OAuth grant (`credential_revoked`), an
  account deleted or locked (`actor_revoked`), or a lost importer permission (`permission_revoked`) stops the run
  before the next batch; written rows stay. Callers who entered from another tenant (delegation, support, platform staff) cannot start one
  (`403 actor_revoked`).
- **Cancel:** `POST …/imports/{id}/cancel` stops before the next batch; written rows stay. An ended import answers
  `409 import_not_cancellable`.
- **Events:** `kernel.import_created`, `kernel.import_finished`, `kernel.import_cancelled` (kept by the audit log).
  `kernel.import_finished` names the person who started it (`requested_by`).
- **MCP:** `kernel.list_importers`, `kernel.create_import` (`content`, `content_base64` or `file_id`),
  `kernel.get_import`, `kernel.list_imports`, `kernel.list_import_errors`, `kernel.cancel_import` — same service.

## Example

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: list-importers -->
```bash
curl -sS "$API/api/v1/kernel/imports/importers" -H "Authorization: Bearer $TOKEN"
```

With `notes` registered (`org_id` empty: your only unit):

```bash
curl -sS "$API/api/v1/kernel/imports/importers/notes.notes/template" -H "Authorization: Bearer $TOKEN" -o notes.csv
printf 'title,body,org_id\nFirst note,Imported from a file,\nSecond note,,\n' > notes.csv
curl -sS -X POST "$API/api/v1/kernel/imports?importer=notes.notes&dry_run=true&name=notes.csv" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  -H 'Content-Type: text/csv' --data-binary @notes.csv
# The answer's `data.id` is the import: set IMPORT to it (IMPORT=$(… | jq -r .data.id) works too).
curl -sS "$API/api/v1/kernel/imports/$IMPORT" -H "Authorization: Bearer $TOKEN"
curl -sS "$API/api/v1/kernel/imports/$IMPORT/errors" -H "Authorization: Bearer $TOKEN"
```

<!-- example: list-imports -->
```bash
curl -sS "$API/api/v1/kernel/imports" -H "Authorization: Bearer $TOKEN"
```

## Offer an importer in a module

Reference: `modules/notes/src/import.rs` (`Importer::new`, `ImportHandler`), declared with `.importers([…])` in
`manifest` and registered with `context.import_handler(…)` in `start` (`modules/notes/src/lib.rs`). Types are in
`autoxide_kernel::imports` (stable tier: no `unstable` feature needed).

- A wrong declaration (key not `<module>.<kind>`, a permission of another module, non-lowercase column) stops the
  server at startup.
- `check` runs outside any transaction: return `Error::validation` with one `FieldError` per column (field = column
  name), or another error for the whole row. A 5xx makes the job retry later. The core keeps the English
  template with its `with_param` values and translates it when someone reads it (`field:<template>`, or the error code, in
  `locales/vi.json`): never build the sentence with `format!`.
- Rows that must be saved together (a document with several lines): `Importer::new(…).grouped_by("document")`, a required
  column. `write` then always receives whole groups (several per batch), in file order: group them by that column.
  `check_group` checks one group as a whole (the lines add up), also in a dry run.
- `write` runs in the kernel's transaction: don't commit it, don't call the network; write through the same service
  functions as the endpoints, and re-check the permission at the row's unit.
- `context.principal()` is the starter, with the permissions they had then and still have (checked again before
  each batch).
- A person or an agent started it? `context.principal().via_mcp()` and `actor_kind()`
  ([MCP tools](../MODULE_GUIDE.md#mcp-tools)).
- `before_write` / `after_write` wrap the transaction (reserve quota, then confirm or release); use
  `ImportBatch::reference()` as the reservation reference — it is stable across retries of the batch.
