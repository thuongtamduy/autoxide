- Module `content`: the revision cleanup, daily website check and search index catch-up schedules, draft preview
  links and the load-test seeding command now name a declared cross-tenant reason (`Manifest::cross_tenant`),
  counted in `kernel_cross_tenant_access_total`. A sweep stops (and the job runs again later) when the tenant
  registry cannot answer, instead of skipping that tenant; a tenant no longer in the registry is still skipped.
- Module `content`: a writer who works in several organization units and creates an entry without `org_id` gets
  the same `org_id` field error as before; an API key for selected records only now gets `permission_denied`
  there. The revision cleanup decides what to delete from the latest committed data, not a read replica.
