- Module `auth`: sign-in provider links made before this release count as automatic. Check every provider
  (`GET /api/v1/auth/oidc-providers`): if `configured_by` is empty or is not the person who set `issuer` and
  `client_id`, have someone who holds the permissions of the staff signing in with it send
  `PATCH /api/v1/auth/oidc-providers/{id}` with `{"confirm_source": true}` and the `ETag` in `If-Match`. Staff with more
  permissions than that person sign in another way once and link the provider again. With `auth.sso_only` on, keep an
  emergency account at hand first.
