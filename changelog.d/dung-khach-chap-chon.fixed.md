- Tenants: provisioning a tenant no longer fails with `tenant_status_locked` when the tenant is renamed, or
  provisioned again, while it is seeding; renaming a tenant without `If-Match` while it is provisioning no longer
  fails with `precondition_failed`.
