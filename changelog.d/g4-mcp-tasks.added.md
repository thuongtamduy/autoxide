- MCP tasks (the `io.modelcontextprotocol/tasks` extension of the 2026-07-28 specification): a client that
  declares the extension gets a task instead of the first state from `kernel.export_tenant`,
  `kernel.move_tenant`, `kernel.migrate_placements` and `catalog.start_import`, polls it with `tasks/get`
  (status, `statusMessage`, the final result) and cancels with `tasks/cancel` where the work can stop.
  Modules declare it with `Tool::runs_in_background(Background::new(…))`.
- Tenant data exports can be cancelled while `pending` or `running`:
  `POST /api/v1/kernel/tenants/{id}/exports/{export_id}/cancel` and the MCP tool
  `kernel.cancel_tenant_export` (event `kernel.tenant_export_cancelled`); the export status gains
  `cancelled`.
- Only the person who asked for a tenant data export, or platform staff, can cancel it
  (`kernel.export_not_yours` otherwise).
