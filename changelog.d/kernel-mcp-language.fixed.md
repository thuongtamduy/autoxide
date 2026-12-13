- MCP tools `kernel.list_work`, `kernel.get_record_activity`, `kernel.navigation` and `kernel.move_tenant` answer in
  the language of the MCP request's `Accept-Language`, as their REST endpoints do (they always answered in English).
- `GET /api/v1/kernel/work/counts` and the MCP tool `kernel.count_work` share one cache of counts.
