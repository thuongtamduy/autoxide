- Modules `plans`, `reporting` and `audit`: every access to the data of another tenant (background sweeps, the
  platform tenant, the report store of a customer tree's root tenant, the `audit.chain` doctor check) now names a
  declared cross-tenant reason (`Manifest::cross_tenant`), counted in `kernel_cross_tenant_access_total`. Sweeps that
  decide what work is left (plan lifecycle, renewals, reminders, expired holds, usage reconciliation, report
  forwarding, audit checkpoints) read the latest committed rows instead of a read replica that may lag.
- Experimental `DataKeysOn` (`autoxide_kernel::unstable::security`) is bound to one tenant: `active`, `all`,
  `retire` and `rotate` no longer take a tenant. Get one with `DataKeys::for_tenant`, `DataKeys::in_sweep` (a tenant
  found while sweeping every tenant of a database), or `DataKeys::relocation_source` / `relocation_target`;
  `DataKeys::on(&Database)` is removed, and `UpgradeContext::data_keys` returns `DataKeys`.
