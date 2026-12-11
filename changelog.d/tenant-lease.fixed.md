- Tenant provisioning now holds a lease kept by the clock of the control database (migration
  `m0002_tenant_lease` adds `lease_holder` / `lease_until` to `kernel_tenants`), not by the clock of
  the application server: servers whose clocks disagree no longer both believe they hold a tenant.
- Reseeding an `active` tenant (`autoxide tenant provision`) holds the lease too: only one
  provisioning or reseeding of a tenant runs at a time; another is refused with 409
  `tenant_provisioning_busy`.
- Deleting a tenant for good (`POST /api/v1/kernel/tenants/{id}/erase`) waits while a provisioning or
  reseeding holds the tenant, whatever its status — including a tenant suspended in the middle of a
  reseed (409 `tenant_erase_provisioning`). A provisioning that failed gives the tenant up at once,
  so it can be deleted without waiting 10 minutes.
