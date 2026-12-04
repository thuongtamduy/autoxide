- Seeding a tenant for a module that was turned on again is now a job of the tenant itself
  (`kernel.seed_dormant_tenant`), queued by the `kernel.seed_dormant` sweep. Moving or splitting a tenant waits for it,
  so a seeding can no longer write into a copy.
