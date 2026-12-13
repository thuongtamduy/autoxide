- auth: secret fields of request bodies (invitation, API key, service-account key, account deletion, re-authentication,
  OAuth token, revoke and consent bodies) are marked `writeOnly` in the OpenAPI document.
- auth: new migration `m0005_list_indexes` adds indexes so every paginated list (users, end users, API keys,
  memberships, sessions, invitations, passkeys, role activations, emergency accounts, support requests, guardrails)
  reads its pages straight from an index on SQLite and Postgres.
- auth: new migration `m0006_delegation_role_index` indexes the live delegations of a role, read on every request
  that enters a child tenant by delegation and by `GET /api/v1/auth/me/tenants`.
