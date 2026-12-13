- `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` report every problem of the filters
  and the paging parameters in one `422`.
- `POST /api/v1/kernel/tenants/{id}/erase` reports every problem of `confirm`, `reason` and the tenant in one `422`.
