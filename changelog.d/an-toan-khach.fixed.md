- A tenant set aside to be deleted (`abandoned`: its provisioning never finished) is now a final
  status like `deleted` and `merged`: `PATCH /api/v1/kernel/tenants/{id}` and provisioning answer
  `409 tenant_status_final` (was `tenant_status_locked`), and it cannot be changed in any way.
- `PUT /api/v1/kernel/tenants/{id}/plan` refuses a tenant that is `abandoned`
  (`409 tenant_status_final`), and checks again inside its transaction that the tenant is not
  deleted or merged (`404 tenant_not_found`), even when the first read came from a lagging replica.
  The plan upkeep takes the plan and usage ledger away from abandoned tenants, so their plan can be
  deleted.
- `PATCH /api/v1/kernel/tenants/{id}` reads the tenant's latest committed row and changes it only if
  its status is still the one read: a tenant merged meanwhile is never reopened.
