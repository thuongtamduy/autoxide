- Deleting a tenant for good first runs the modules' `BeforeTenantErased` hooks (contributed in `start`, or
  `DormantContext::before_tenant_erased` while off): `conversations` deletes call recordings still held by the
  voice provider, and stops the deletion (the tenant stays suspended) while that provider's connector is off.
- The plan (dry run) of a tenant split or merge counts the rows of turned-off modules whose tables exist only at
  the source, without creating tables at the target.
