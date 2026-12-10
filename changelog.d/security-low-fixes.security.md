- Module `auth`: approving an MCP / OAuth client now asks for a recent sign-in or `POST /api/v1/auth/me/reauth`
  (`step_up_required`), also for clients from dynamic registration, and is refused when the session ended
  (password changed, signed out) after the request was authenticated.
- Module `auth`: on a read-only tenant, a sign-in link no longer claims an account whose email is not verified yet,
  and an outside sign-in no longer links an existing account by email (`tenant_read_only`); signing in to an account
  as it is still works.
- Module `auth`: changing or deleting a role, assigning roles and revoking a delegation take their locks in one
  order, so concurrent changes run one after the other instead of overwriting each other or deadlocking on
  PostgreSQL; a delegation is checked against the role as it is when it is saved.
- Module `audit`: the CSV export also neutralizes cells that start with `=`, `+`, `-`, `@`, tab or CR after leading
  spaces.
