- auth: secret fields of request bodies (invitation, API key, service-account key, account deletion, re-authentication,
  OAuth token, revoke and consent bodies) are marked `writeOnly` in the OpenAPI document.
- auth: new migration `m0005_list_indexes` adds indexes so every paginated list (users, end users, API keys,
  memberships, sessions, invitations, passkeys, role activations, emergency accounts, support requests, guardrails)
  reads its pages straight from an index on SQLite and Postgres.
