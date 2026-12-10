- Module `audit`: filter the log by time with `from` / `to` (RFC 3339) on `GET /api/v1/audit` and the tool
  `audit.list_entries`; the tool also takes `actor_kind` and `include_actor`, like REST.
- Module `audit`: `GET /api/v1/audit/export?format=ndjson|csv` exports the entries a filter matches as one
  file (oldest first, at most 20000 entries and 32 MB; more answers `422 audit.export_too_large`).
- Module `audit`: `GET /api/v1/audit/verification` and the tool `audit.verify_chain` (new permission
  `audit.verify`) check the tenant's hash chain and latest outside checkpoint, answering `intact` or
  `broken` with the first broken entry.
- Module `audit`: entries carry `org_id`, the unit of the record that changed. Guide: `docs/AUDIT.md`.
