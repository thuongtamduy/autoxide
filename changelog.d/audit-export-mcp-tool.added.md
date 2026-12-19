- Module `audit`: MCP tool `audit.export_entries` exports the audit log as NDJSON or CSV content, with the same filters,
  masking, permission (`audit.read`) and `audit.log_exported` record as `GET /api/v1/audit/export`. The content comes
  back in the answer, so the tool allows at most 2000 entries and 1 MB of content (`audit.export_too_large_for_tool`
  above that); download larger exports with the REST endpoint.
