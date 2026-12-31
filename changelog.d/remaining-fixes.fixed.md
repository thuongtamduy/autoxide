- Module `auth`: turning the tenant setting `auth.require_mfa` on while no active administrator has two-step sign-in
  is refused (409 `auth.admin_needs_second_factor`), as for `requires_mfa` of the role `admin`.
- Module `auth`: a command on another person's account checks again, when it writes, that the caller covers that
  account's permissions (403 `auth.target_has_more_permissions`); a command on another account or API key, or one that
  gives, changes or deletes a role, whose caller lost access while it ran changes nothing and answers 409
  `auth.access_changed`. Moving a unit out of the branch of an API key and a command of that key now wait for each
  other.
- Module `auth`: `POST /oauth/token` and `POST /oauth/revoke` answer 503 `temporarily_unavailable` (with
  `Retry-After`) when the tenant cannot be looked up, so the client keeps its token and tries again; the cause is
  logged. An OAuth access token gets 503 then too, not 401. A code or refresh token is spent only together with the new
  tokens being saved, so a server error in between leaves it usable.
- Module `auth`: the hourly clean-up finds old invitations and token-exchange approvals through indexes (migration
  `m0023_sweep_indexes`) instead of reading the whole tables.
- A tenant just suspended, or otherwise changed, is no longer served from an older copy for up to
  `AUTOXIDE_TENANCY_CACHE_SECONDS` on the server that changed it.
- SQLite: a read with a time limit (`Sql::within`) that gets no database connection in time answers 503
  `database_busy` instead of 500.
- Module `mail`: a mail that ends without being sent at its first try (`failed`, `bounced`, `skipped`) gives its
  `dedupe_key` back, so it can be sent again once the cause is put right.
- Modules `mail`, `notifications`: errors on `attachments[i]` number the files as the caller listed them, also when a
  file is listed twice, and name every place.
- Module `auth`: two commands that revoke the same API key at once record one `auth.api_key_revoked`; the second answers
  404 `auth.api_key_not_found`.
