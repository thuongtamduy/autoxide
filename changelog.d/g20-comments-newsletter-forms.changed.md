- Modules `comments`, `newsletter` and `forms`: their retention sweeps, the newsletter consent backfill,
  emailed link tokens (verify, unsubscribe, confirm, preferences) and the comments benchmark seed now reach
  other tenants only through declared cross-tenant reasons (`Manifest::cross_tenant`), counted in
  `kernel_cross_tenant_access_total`.
