- Bulk import of CSV and Excel (`.xlsx`) files, shared by every module: a module declares an importer in
  `Manifest::importers` (`<module>.<kind>`, typed columns, the permission it needs) and registers an `ImportHandler`
  with `StartContext::import_handler` (`autoxide_kernel::unstable::imports`) that checks one row and writes a batch in
  the kernel's transaction. `POST /api/v1/kernel/imports` takes the raw file (CSV in UTF-8 with or without a BOM, `,`
  or `;`; the first sheet of an `.xlsx`), with `dry_run` and an optional column `mapping`; a background job reads it
  row by row, writes batches of 500 and goes on after the last saved batch when restarted. Progress, cancelling, row
  errors as JSON or as CSV (cells defused against formulas), a CSV template per importer, the same operations as MCP
  tools, audited events `kernel.import_*`. Settings `AUTOXIDE_IMPORT_MAX_BYTES`, `AUTOXIDE_IMPORT_MAX_ROWS`,
  `AUTOXIDE_IMPORT_MAX_ERRORS`, `AUTOXIDE_IMPORT_RETENTION_DAYS`; permission `kernel.imports.manage` to see and
  cancel every import of the tenant. Guide: `docs/guides/bulk-import.md`.
- Module `files`: a file uploaded through `/api/v1/files/uploads` can be imported by id
  (`POST /api/v1/kernel/imports?file_id=…`, or `file_id` of the MCP tool `create_import`), read under the module's
  own download rule; the kernel reads it through the trait `UploadedFiles` that `files` publishes.
- Module `notes`: the importer `notes.notes` (title, body, unit), as an example for module authors.
