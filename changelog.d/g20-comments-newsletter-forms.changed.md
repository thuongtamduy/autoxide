- Modules `comments`, `newsletter` and `forms`: their retention sweeps, the newsletter consent backfill,
  emailed link tokens (verify, unsubscribe, confirm, preferences) and the comments benchmark seed now reach
  other tenants only through declared cross-tenant reasons (`Manifest::cross_tenant`), counted in
  `kernel_cross_tenant_access_total`.
- Modules `comments` and `forms`: their daily clean-up no longer deletes rate-limit counters itself; the kernel's
  hourly clean-up removes them, as for every module (counters are now kept up to 25 hours instead of 24).
