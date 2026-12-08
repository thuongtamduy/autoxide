- Modules `promotions` and `shipping`: creating a record without `org_id` when you work in several
  organization units now fails with the kernel's `org_required` (was `promotions.org_required` /
  `shipping.org_required`); an API key fenced to one unit gets that unit by default, and an API key
  for selected records only gets `permission_denied` (was `org_out_of_scope`).
- Modules `ledger`, `invoices`, `orders`, `promotions`, `tax`, `shipping` and `mail`: every background job
  that sweeps all tenants now names a declared cross-tenant reason (`Manifest::cross_tenant`), counted in
  `kernel_cross_tenant_access_total`.
