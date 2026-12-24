- Module `auth`: an account link to a sign-in provider is valid only with the `issuer` and `client_id` that created it.
  Changing either (`PATCH /api/v1/auth/oidc-providers/{id}`) removes every account link to the provider, in the same
  transaction, and ends sign-ins in progress. The answer and the event `auth.oidc_provider_updated` say how many links
  went (`removed_links`). Links are not checked in retrospect: if the `issuer` or `client_id` of a provider was changed
  before this release, delete the provider and add it again. Changing `issuer` while a client secret is stored needs the new `client_secret` in the same
  request.
