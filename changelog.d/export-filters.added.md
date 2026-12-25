- Bulk export takes filters: an exporter declares them (`Exporter::filters`, `ExportFilter`: text, id, choice, date, yes / no,
  one value or a list), `GET /api/v1/kernel/exports/exporters` lists them, and `POST /api/v1/kernel/exports` and the MCP tool
  `kernel.create_export` accept `filters`. An unknown filter or a wrong value answers 422 with every problem at once; a
  handler reads the checked values with `ExportContext::filters`. The export shows the filters it was started with to
  the person who started it.
- `auth.members` can be exported by unit and role, `organizations.units` by branch, type and status, `notes.notes` by title.
