- Kernel: sweeping every tenant has one way, `sweep_all_tenants(&REASON)?` with a `CrossTenant` the module declares in
  `Manifest::cross_tenant`. Removed `ControlPlane::all_tenants(&str)`, `ControlPlane::all_tenants_in` and
  `JobContext::all_tenants(&str)` (free-text reason); `unstable::throttle::Throttle::purge` no longer accepts a raw
  `Database` (pass the write transaction of a sweep); `unstable::tenancy::DatabaseRegistry::all_tenants` is gone
  (modules use `TenantDirectory::every_tenant` with a declared reason). `cargo xtask check` (rule `cross-tenant`)
  refuses the old calls.
