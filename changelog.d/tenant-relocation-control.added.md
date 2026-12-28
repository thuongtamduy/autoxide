- A split or merge of tenants that has not switched the tenants yet can be cancelled: `tenant relocation-cancel <id>`,
  `POST /api/v1/kernel/relocations/{id}/cancel` and the MCP tool `kernel.cancel_relocation` (permission
  `kernel.tenants.relocate`). The copied rows are deleted and the tenants serve again.
