- Module `auth`: each tenant chooses how platform staff may enter its data for support
  (`GET` / `PUT /api/v1/auth/support-access/mode`): `disabled`, `per_request` (the default) or `standing`. Changing
  it needs `auth.support_access.manage` at the root unit, a person of the tenant signed in themselves, and a recent
  sign-in. The tree setting `auth.support_access` is gone; every tenant starts at `per_request`.
- Module `auth`: under `per_request`, platform staff ask with `POST /api/v1/auth/support-requests` (role, `read` or
  `write`, 1 to 4 hours, reason, ticket number); the tenant approves or rejects it in `/api/v1/kernel/approvals`
  (permission `auth.support_access.approve`); once approved the staff member gets a grant for exactly what was
  asked. A direct `support` grant (`POST /support-grants`) now works only under `standing`
  (`auth.support_request_required` otherwise); `GET /support-grants/allowed` returns the tenant's `mode`.
- Module `auth`: support grants have a `scope`: `read` keeps only the permissions that merely view (risk `read`).
  A `legal_request` grant can be kept from the tenant (`withhold_notice`) until disclosed
  (`POST /api/v1/auth/support-grants/{id}/disclose`). New events `auth.support_access_mode_changed`,
  `auth.support_access_requested`, `auth.support_access_expired`.
- Kernel: a caller with read-only access (a `read` support grant) gets 403 `read_only_access` for every change, on
  REST and MCP alike. A person whose permissions are temporary (an activated eligible role) or conditional (address
  or hour conditions on a membership) cannot make a record share to themselves, a role they hold or a unit of theirs
  outlive them: such a share ends with the activation, and is refused (`kernel.share_self_temporary`) for conditional
  permissions.
