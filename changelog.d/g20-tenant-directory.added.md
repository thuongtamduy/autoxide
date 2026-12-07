- Kernel: `TenantDirectory` (`autoxide_kernel::unstable::tenancy`, `context.kernel::<TenantDirectory>()`,
  `DormantContext::tenants()`), the door through which a module opens another tenant, the platform tenant, every tenant,
  every database (`DatabaseSweep`) or every file store. Each call takes a `CrossTenant` reason
  (`autoxide_kernel::tenancy::CrossTenant`) that the module declares in the new `Manifest::cross_tenant`; an undeclared
  reason is refused, and each use is counted in `kernel_cross_tenant_access_total{module, kind}`.
  It replaces `DatabaseRegistry` for modules before 1.0. `docs/COMPATIBILITY.md` states what tenant isolation
  between modules does and does not promise.
