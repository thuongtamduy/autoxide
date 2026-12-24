- `autoxide_kernel::unstable::imports` keeps only `UploadedFiles` and `UploadedFile`; the rest moved to
  `autoxide_kernel::imports`.
- The row errors of a bulk import (`GET /kernel/imports/{id}/errors`, its CSV download, the MCP tool) and the reason a
  whole import failed are told in the language of whoever reads them (`Accept-Language`), not in English only.
- Bulk import takes off the `'` that bulk export puts before a cell a spreadsheet would run as a formula, so an exported
  file imports with its old values.
