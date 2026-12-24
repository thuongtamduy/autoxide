- `Principal::via_mcp()`: a module sees whether a call came through the MCP endpoint, the kernel's own tools
  included, also in a job started by such a call (bulk import). The kernel sets it; a client cannot claim or drop it.
- Bulk import is stable: `autoxide_kernel::imports` (`Importer`, `ImportColumn`, `ColumnKind`, `ImportHandler`,
  `ImportContext`, `ImportBatch`, `ImportRow`), `Manifest::importers` and `StartContext::import_handler` need no
  `unstable` feature.
- Bulk export: a module declares an exporter (`Manifest::exporters`, `StartContext::export_handler`,
  `autoxide_kernel::exports`) and the core builds its CSV file in the background, checks the person again before each page,
  serves the file only to them and deletes it after `AUTOXIDE_EXPORT_RETENTION_DAYS` (7), with their account, or when the
  tenant is split or merged. REST under `/api/v1/kernel/exports`, MCP tools `kernel.create_export`,
  `kernel.download_export`…, permission `kernel.exports.manage`, `AUTOXIDE_EXPORT_MAX_ROWS`
  (guide: `docs/guides/bulk-export.md`).
