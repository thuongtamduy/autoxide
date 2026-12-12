- Module `auth`: deleting another user's account (`DELETE /api/v1/auth/users/{id}`, MCP `delete_user`) and enabling a
  disabled end-user account (`PATCH /api/v1/auth/end-users/{id}`, MCP `update_end_user`) need a recent sign-in
  (step-up), like enabling a staff account. Checks before acting on another account read the latest committed data.
- Module `auth`: the platform tenant no longer grants delegations (422, field code `auth.delegation_from_platform`);
  platform staff enter tenants with support access, and older platform delegations neither open a tenant nor appear in
  `GET /api/v1/auth/me/tenants`. A child tenant can revoke a delegation it received with
  `DELETE /api/v1/auth/delegations/{id}` (MCP `revoke_delegation`). Entering a child tenant
  applies a role's latest rules, such as a newly required second factor, at once.
