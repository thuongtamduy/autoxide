- Module `auth`: the built-in `admin` role now requires two-step sign-in (`requires_mfa: true`) in new tenants and,
  through migration `m0011_admin_requires_mfa`, in existing ones. An administrator without an authenticator app or
  passkey can still sign in, read `GET /api/v1/auth/me` (`mfa_required: true`), turn on two-step sign-in and sign
  out, but gets 403 `mfa_enrollment_required` for every permission (API keys included) until it is on. A tenant can
  turn it off again with `PATCH /api/v1/auth/roles/{id}` after its administrator has two-step sign-in.
