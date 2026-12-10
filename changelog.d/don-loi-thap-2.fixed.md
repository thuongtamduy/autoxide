- Tenants: a tenant whose provisioning never finished is set aside as the new status `abandoned` when it is
  deleted for good; if the deletion stops midway it can only be deleted again, never reopened with `PATCH`
  (409 `tenant_status_locked`) or provisioned. A provisioning renews its lease every 2 minutes while seeding,
  so a long seeding is never taken for a stopped one.
- Tenant merge: once the merged tenant is cleaned, every file left under its `tenants/<id>/` prefix (exports,
  files of rows that did not move) is deleted, as when a tenant is deleted for good.
