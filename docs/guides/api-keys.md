# API keys for programs and AI agents

Read when: a script, build or AI agent calls the API without a person signing in.

- A key never does more than its owner can, and only its listed `permissions`; beyond them: `403`. Give each key the
  least its job needs. `kind` (`human` or `agent`) is recorded in the audit log; `agent` keys wait for a person's
  approval on risky commands ([MCP](mcp.md)). Other options (expiry, allowed IPs, unit): OpenAPI.
- Creating one needs [proof that it is you](authentication.md#your-account) (`current_password`, `totp_code`, a
  passkey or a `reauth_token`), so a stolen access token cannot mint a key that outlives it.
- The key is shown **once**. Format `axk1_<tenant id, 32 hex>_<random>`: it names its tenant, so no
  `Autoxide-Tenant` header or tenant domain is needed. Send it as `Authorization: Bearer axk1_…`.
- Keys have their own rate limit (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`). A revoked or unknown key answers `401` before it is
  counted (unless its address is already over the address limit: `429`).
- Administrators with `auth.api_keys.manage`: `GET /api/v1/auth/all-api-keys` (`user_id=` filter, never secrets) and
  `DELETE /api/v1/auth/all-api-keys/{id}` revoke anyone's key, e.g. when it leaks.

## Rate limits for scripts and benchmarks

A loop that calls the API as fast as it can meets `429 rate_limited` almost at once: by default one client address may
make 600 requests a minute (burst 60) and one API key 120 a minute (burst 30), `Retry-After` says how long to wait, and
the `RateLimit` header shows what is left. For a script: pace it below the limit and wait `Retry-After` on a `429`.
For a benchmark or an import on your own server, raise the limits in the server's configuration
(`AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, `AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`, and the `…_BURST` pair; `0`
turns a limit off) and restart; leave the defaults on a server other people use.

## Service accounts

Use one when a program must keep working whoever leaves the team: the key belongs to the service account, not to a
person.

Before a service account's key expires, the event `auth.api_key_expiring` is recorded once: 14 days ahead, or halfway
through the life of a key that lives less than 28 days. Replace the key before `expires_at`. Keys of people get no such event.

- A service account is not a person: no email, password or sign-in; it acts only through its keys, recorded in the
  audit log as `actor_kind` `service`. At most 50 per tenant (a tenant merged from two may hold more, but cannot create
  another until it is under the limit); not counted in the limit `auth.members`.
- `POST /api/v1/auth/service-accounts` (`auth.service_accounts.manage`) creates one with no role. Give it roles with
  `PUT /api/v1/auth/users/{id}/memberships` — never `admin` or a role that requires two-step sign-in (`422`).
- `POST /api/v1/auth/service-accounts/{id}/api-keys` creates its key: from a recent sign-in (step-up), confirmed with
  **your** password or second factor, and only if you hold every permission the service account has. Each key
  permission must be held by both. There is no MCP tool for it.
- `PATCH /api/v1/auth/service-accounts/{id}` with `{"disabled": true}` revokes all its keys at once;
  `DELETE /api/v1/auth/service-accounts/{id}` removes it. Revoke one key with `DELETE /api/v1/auth/all-api-keys/{id}`.

## Example

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

Without `uuidgen` (a minimal container, Windows Git Bash), use `$(cat /proc/sys/kernel/random/uuid)` on Linux,
`$(python3 -c 'import uuid; print(uuid.uuid4())')` anywhere Python is installed, or `[guid]::NewGuid()` in PowerShell:
any random UUID works as the `Idempotency-Key`, a new one for each new request.

<!-- example: create-key -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Reporting script","permissions":["auth.roles.read"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: KEY=.data.key
# save: KEY_ID=.data.id
```

<!-- example: use-key -->
```bash
curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $KEY"
```

<!-- example: beyond-its-permissions -->
```bash
curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $KEY" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"not-allowed"}'
# expect: 403
```

<!-- example: revoke-key -->
```bash
curl -sS -X DELETE "$API/api/v1/auth/api-keys/$KEY_ID" -H "Authorization: Bearer $TOKEN"
# expect: 204
```

<!-- example: revoked-key-is-refused -->
```bash
curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $KEY"
# expect: 401
```
