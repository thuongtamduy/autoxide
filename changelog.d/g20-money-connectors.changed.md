- Modules `ledger`, `invoices`, `orders`, `promotions`, `tax`, `shipping` and `mail`: every background job
  that sweeps all tenants now names a declared cross-tenant reason (`Manifest::cross_tenant`), counted in
  `kernel_cross_tenant_access_total`.
