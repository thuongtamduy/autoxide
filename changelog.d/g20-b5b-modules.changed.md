- Modules `automations` and `catalog`: creating a record without `org_id` when you work in several
  organization units now fails with the kernel's `org_required` (was `automations.org_required` /
  `catalog.org_required`); an API key fenced to one unit gets that unit by default.
- Modules `idempotency`, `analytics`, `automations`, `notifications`, `support` and `catalog`: every
  background job that sweeps all tenants, the unsubscribe link, platform notices, `Notifier::notify` and
  the `catalog` operator tasks now name a declared cross-tenant reason (`Manifest::cross_tenant`), counted
  in `kernel_cross_tenant_access_total`.
