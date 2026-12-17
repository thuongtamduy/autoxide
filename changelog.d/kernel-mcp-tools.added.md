- MCP tools for the kernel endpoints that had none: tenants (`kernel.create_tenant`, `kernel.update_tenant`,
  `kernel.erase_tenant`), a tenant's settings (`kernel.list_settings_of_tenant`, `kernel.set_setting_of_tenant`,
  `kernel.delete_setting_of_tenant`), `kernel.list_placements`, `kernel.list_placement_migrations`, tenant exports
  (`kernel.list_tenant_exports`, `kernel.create_tenant_export_link` to get the file), splits and merges
  (`kernel.relocate_tenant`, `kernel.get_relocation`, `kernel.request_relocation`, `kernel.get_relocation_request`),
  `kernel.remove_tenant_domain`, `kernel.delete_sandbox` and `kernel.download_import_template`. They call the same
  services with the same permissions as REST; the destructive ones wait for a person's approval when an AI agent calls
  them. The record-sharing tools (`kernel.list_share_kinds`, `kernel.list_shares`, `kernel.share_record`,
  `kernel.revoke_share`) are now always listed with the sharing routes.
- Creating a download link for a tenant's data export (`POST /api/v1/kernel/tenants/{id}/exports/{export_id}/link`,
  `kernel.create_tenant_export_link`) now waits for a person's approval when an AI agent calls it, and the link is never
  cached.
