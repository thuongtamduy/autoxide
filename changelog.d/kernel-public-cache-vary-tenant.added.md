- Kernel: `PublicCache::vary_tenant()` adds `Vary: Autoxide-Tenant` to a public cached answer, so a shared cache
  keeps one copy per tenant when anonymous callers pick the tenant with that header.
