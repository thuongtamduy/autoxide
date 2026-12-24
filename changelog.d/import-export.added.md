- `Principal::via_mcp()`: a module sees whether a call came through the MCP endpoint, the kernel's own tools
  included, also in a job started by such a call (bulk import). The kernel sets it; a client cannot claim or drop it.
- Bulk import is stable: `autoxide_kernel::imports` (`Importer`, `ImportColumn`, `ColumnKind`, `ImportHandler`,
  `ImportContext`, `ImportBatch`, `ImportRow`), `Manifest::importers` and `StartContext::import_handler` need no
  `unstable` feature.
