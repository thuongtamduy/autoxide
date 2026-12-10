- Kernel feature flags: turning a flag on or off for the whole tenant (`PUT` / `DELETE
  /api/v1/kernel/flags/{key}/tenant` and the matching MCP tools) now needs `kernel.flags.manage` at the
  tenant's root unit; a grant held only in a branch, or under a branch fence, gets 403 `org_out_of_scope`.
