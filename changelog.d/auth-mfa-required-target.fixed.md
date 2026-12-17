- Module `auth`: `GET /me` computes `mfa_required` for the tenant being entered (through a delegation: the delegated
  roles and `auth.require_mfa` of either tenant), and each row of `GET /me/tenants` has `mfa_required`, so a client
  sees which tenants wait for two-step sign-in.
