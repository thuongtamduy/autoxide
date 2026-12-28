- A split or merge of tenants that has not switched the tenants yet can be cancelled: `tenant relocation-cancel <id>`,
  `POST /api/v1/kernel/relocations/{id}/cancel` and the MCP tool `kernel.cancel_relocation` (permission
  `kernel.tenants.relocate`). The copied rows are deleted and the tenants serve again. When the target database is busy or
  down, the tenants serve again all the same and `error` says so; cancelling the run again deletes what stayed there, and a
  move that meets those rows is refused with `tenant_move_rows_left`, which names the run.
