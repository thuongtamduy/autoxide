- MCP tools `kernel.export_tenant`, `kernel.get_tenant_export` and `kernel.cancel_tenant_export` take the same
  permissions as their REST endpoints (`kernel.data.export`, or `kernel.tenants.operate` for platform staff), so
  platform staff can use them on the platform tenant as over REST.
