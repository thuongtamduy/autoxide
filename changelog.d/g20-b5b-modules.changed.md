- Modules `idempotency`, `analytics`, `automations`, `notifications`, `support` and `catalog`: every
  background job that sweeps all tenants, the unsubscribe link, platform notices, `Notifier::notify` and
  the `catalog` operator tasks now name a declared cross-tenant reason (`Manifest::cross_tenant`), counted
  in `kernel_cross_tenant_access_total`.
