# Bulk export: CSV files

Read when: getting many records out as a CSV file, or offering an exporter in a module.

A module declares an **exporter** (key `<module>.<kind>`, columns, filters, permission); the core reads its rows in the
background as the person who asked, keeps the file, serves it to that person and deletes it. The counterpart of
[bulk import](bulk-import.md): an exporter and an importer with the same column names make files that import again. `GET
/api/v1/kernel/exports/exporters` lists those you may use; a standard server has `organizations.units`,
`privacy.requests`, `privacy.breaches` and `auth.members` (one row per person, role and unit; needs `auth.read_personal`
and `auth.users.read`, which cover every unit of the tenant). The examples use `notes.notes` of the sample module `notes`
(how to add it: [bulk import](bulk-import.md)). To export all the data of a tenant instead, see
[`OPERATIONS.md`](../OPERATIONS.md).

## Rules

- **Flow:** `POST /api/v1/kernel/exports` with `{"exporter": "…"}` answers `201`, `queued`; a job then writes the file.
  `status`: `queued`, `running`, `succeeded` (download it), `failed` (reason in `error`). Then
  `GET …/exports/{id}/download`.
- **What is in the file:** the rows the person may see, no more: the module's own list, with its scope and masking. The
  person is checked again before each page of 200 rows: a lost permission (`permission_revoked`), account
  (`actor_revoked`) or credential (`credential_revoked`), or narrower access than when the file was started
  (`export_access_narrowed`), fails the export and no file is kept. Access gained while
  it runs does not reach the file.
- **Filters:** `{"exporter": "…", "filters": {"status": "active"}}`; each exporter lists those it takes in `filters` of `GET
  …/exports/exporters` (`name`, `type` `text` / `uuid` / `choice` / `date` / `boolean`, `choices`, `max_length`, `not_before`).
  One value each, or a list of 1 to 100 where `many` is `true` (rows matching any). Rows match all the filters given. Leave a
  filter out not to filter by it: `null`, blank text (accent marks alone included) and an empty list are refused. An unknown filter or a wrong value answers
  `422 validation_failed` with every problem at once, on `filters.<name>`. A filter only narrows the file: a unit you may
  not see gives no row, not an error. The export keeps its `filters` until it is deleted and shows them to the person who
  started it while they have its permission (`null` otherwise, and always for an API key limited to chosen records or to one unit); no
  event, log or tenant data export has them. For the same reason an export with filters keeps only the `code` of what its module
  refused, and the sentence with every value masked (`•••`). An export still waiting when an upgrade changes the filters of its exporter fails with `export_filters_changed`.
- **Format:** CSV in UTF-8 with a BOM, `,`, CRLF, column names in the first row; money in the smallest unit, dates
  `YYYY-MM-DD`, moments RFC 3339 in UTC.
- **Formulas:** a text cell a spreadsheet would run as a formula (`=`, `+`, `-`, `@`, their full-width forms, tab or carriage
  return first, also after spaces or quotes) gets one `'` in front, and so does a part of a cell after a `;`, a tab or a line
  break: a spreadsheet set to split at `;` reads that part as a cell of its own. Bulk import takes exactly those marks off.
  Numbers are not touched. Open the file as comma-separated.
- **Who gets the file:** only the person who started the export, with the exporter's permission, while they still reach
  everything they reached when the file was started: every permission, role and unit, no record share ended, no unit moved
  out of their branch, with the sign-in or API key they use now (a "selected records only" key gets only its own files).
  Otherwise `403 export_access_narrowed`: start the export again. `kernel.exports.manage` sees and deletes every export of the
  tenant but never gets a file (`403 export_not_yours`). Callers who entered from another tenant (delegation, support,
  platform staff) cannot export (`403 actor_revoked`).
- **How long:** `AUTOXIDE_EXPORT_RETENTION_DAYS` (7; never longer than `AUTOXIDE_SYNC_RETENTION_DAYS`, while an ended record
  share is still known), then `410 export_expired` and the file is deleted. Sooner with
  `DELETE …/exports/{id}` (an AI agent's call waits for a person's approval), when the person's account is deleted, and
  for every export of a tenant that is split or merged.
- **Limits:** `AUTOXIDE_EXPORT_MAX_ROWS` (`export_too_many_rows`); three exports queued or running per person
  (`409 export_too_many_open`). Files are in the server's file storage (module
  `files`); without one, `503 kernel.export_storage_unavailable`.
- **Read-only tenants** by plan can still export; the plan must include the exporter's module.
- **Events:** `kernel.export_created`, `kernel.export_finished`, `kernel.export_downloaded`, `kernel.export_deleted` (kept
  by the audit log). `kernel.export_finished` names the person who started it (`requested_by`).
- **MCP:** `kernel.list_exporters`, `kernel.create_export`, `kernel.get_export`, `kernel.list_exports`,
  `kernel.download_export` (up to 1 MiB), `kernel.delete_export` — same service.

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

<!-- example: list-exporters -->
```bash
curl -sS "$API/api/v1/kernel/exports/exporters" -H "Authorization: Bearer $TOKEN"
```

Only the active units below one unit:

```bash
curl -sS -X POST "$API/api/v1/kernel/exports" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"exporter":"organizations.units","filters":{"under":"'"$UNIT"'","status":"active"}}'
```

With `notes` registered:

```bash
curl -sS -X POST "$API/api/v1/kernel/exports" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" --json '{"exporter":"notes.notes"}'
# The answer's `data.id` is the export: set EXPORT to it.
curl -sS "$API/api/v1/kernel/exports/$EXPORT" -H "Authorization: Bearer $TOKEN"
curl -sS "$API/api/v1/kernel/exports/$EXPORT/download" -H "Authorization: Bearer $TOKEN" -o notes.csv
```

<!-- example: list-exports -->
```bash
curl -sS "$API/api/v1/kernel/exports" -H "Authorization: Bearer $TOKEN"
```

## Offer an exporter in a module

Reference: `modules/notes/src/export.rs` (`Exporter::new`, `ExportHandler`), declared with `.exporters([…])` in `manifest`
and registered with `context.export_handler(…)` in `start` (`modules/notes/src/lib.rs`). Types are in
`autoxide_kernel::exports` (stable tier); column types are `autoxide_kernel::imports::ColumnKind`.

- `page(context, page)` returns one `Page<ExportRow>`: call the same service function as the module's REST list with
  `context.principal()` and `page`, then `.map(…)` each item to
  `ExportRow::new().with("title", note.title).with("qty", 3)`. Never read rows around that function: the kernel cannot
  see that a row is out of the person's scope.
- **Filters:** `.filters(&FILTERS)` on the `Exporter`, with `ExportFilter::text` / `uuid` / `choice` / `date` / `boolean`, then
  `.many()`, `.max_length(n)`, `.not_before("created_from")` (the end of a range of days). The kernel checks the values;
  read them in `page` with `context.filters()`: `text`, `texts`, `uuid`, `uuids`, `date`, `boolean`, each `None` when not given.
  A name the exporter does not declare, or another type, is an error.
  - Pass them to the service function of the list, **next to** the person's scope, never instead of it: a filter by unit is a
    second condition. A filter that includes sub-categories or sub-units is resolved there too.
  - An unknown id gives no row. Do not answer that it exists or not: the person may not see it.
  - Say in the description what the filter means: whether the unit's branch counts, whether the last day counts, the time zone.
  - Never log the values: they may be personal data. An error of `page` may name one: in a run with filters the core keeps its
    code and its sentence with the values masked, no field and no cause. Write both in the program and fill the sentence with
    `with_param`; one built with `format!` is replaced (`export_handler_failed`). Test each filter: a page with rows
    fails the export when a filter that was given was not read, but the core cannot see one that was read and not applied.

  ```rust
  const FILTERS: [ExportFilter; 4] = [
      ExportFilter::uuid("category_id", "Only items of these categories and the ones below them.").many(),
      ExportFilter::choice("status", &["draft", "active"], "Only items in this status."),
      ExportFilter::date("created_from", "Only items created on this day (UTC) or later."),
      ExportFilter::date("created_to", "Only items created on this day (UTC) or earlier.").not_before("created_from"),
  ];
  // In `page`: let categories = context.filters().uuids("category_id")?;
  ```
- Pages are asked in ascending order until `next_cursor` is `None`. An error below 500 ends the export with its code; a
  server error makes the job start the file again.
- `with` takes text, whole numbers, `bool`, `Date`, `Timestamp`, `Uuid` and `Option` of them. A column left out is empty; a
  column the exporter does not declare, or a value of another type, fails the export (a mistake in the module).
- Give a column the name of the importer's column so the file imports again; columns an importer does not know are
  ignored.
- The permission is one of the module's own; a wrong declaration stops the server at startup.
- Do not defuse formulas or write CSV yourself, and keep no copy of the file.
- Tests: `.provide::<dyn Storage>(Arc::new(MemoryStorage::new()))` and `.publish_users()` on the `TestApp` builder
  (`modules/notes/src/export_tests.rs`).
