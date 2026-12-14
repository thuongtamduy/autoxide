- Module `auth`: on SQLite, `GET /api/v1/auth/me`, the MCP tool `auth.whoami` and sign-in no longer read every
  membership of the tenant to work out whether the caller's roles require two-step sign-in; the check now reads only
  the caller's own memberships and second factors.
