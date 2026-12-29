# Limits for tenants

Read when: limiting how much a tenant may use (storage, staff, units, mail, monthly requests), or handling a "limit used
up" answer.

## Rules

- **Every module is on for every tenant.** Limits say how much a tenant may use, never which modules it has; a module is
  turned off for the whole installation with `AUTOXIDE_MODULES`.
- **No level, no limit.** Limits with a server default (`kernel.sandboxes`, `kernel.api_rate_per_minute`,
  `mail.rate_per_minute`, `mail.rate_per_hour`) keep it. The platform tenant is never limited
  (`409 limits_platform_tenant`).
- **Permissions:** platform-tenant account with `kernel.limits.manage` (write) / `kernel.limits.read`; the `admin` role
  has both. A tenant reads its own limits and usage with `kernel.usage.read` (`GET /api/v1/kernel/usage`).
- **Limits** are declared by modules (`files.storage_bytes`, `auth.members`, `kernel.api_requests`…), each with a
  kind: `count` (records), `amount` (in use), `metered` (per month). `GET /api/v1/kernel/modules` lists them.
- **Default levels** (`PUT /api/v1/kernel/limits`) apply to every tenant; **a tenant's own levels**
  (`PUT /api/v1/kernel/tenants/{tenant}/limits`, needs `AUTOXIDE_TENANCY_MODE=multi`) replace them key by key. `limits`
  maps key → level, `null` = unlimited, and replaces the whole map: `{}` removes every level. Unknown keys, negative
  levels: `422` listing every problem.
- **`version`** in each answer goes into `If-Match` of the next change (MCP: `version`): `412 precondition_failed` when
  someone changed the levels since. An AI agent must send it, and its change waits for a person's approval.
- **The answer** for a tenant shows each limit's `max` and `used`. Existing usage counts at once: a tenant over a new
  level keeps its data but cannot add more.
- **Changes apply** at once on the server that made them, on others within `AUTOXIDE_TENANCY_CACHE_SECONDS`. A job
  every 10 minutes releases reservations left by crashed requests and recounts usage.
- **Billing:** the core has no plans, prices or payments. A billing module sets levels through this API, or publishes
  `dyn Entitlements`; the kernel then uses it and this API is not served.
- **MCP:** `kernel.get_default_limits`, `kernel.set_default_limits`, `kernel.get_tenant_limits`,
  `kernel.set_tenant_limits`, `kernel.get_my_usage`.

## What a tenant gets when a limit is used up

| Answer | When | What to do |
| --- | --- | --- |
| `403 limit_exceeded` (`limit`, `used`, `max`) | `count` / `amount` limit | Free some up, or have platform staff raise the level |
| `429 quota_exhausted` + `Retry-After` | `metered` limit (e.g. `kernel.api_requests`) | Wait; resets on the 1st (UTC). Counted per server and summed each minute, so a tenant may go slightly over. Core endpoints (`/api/v1/kernel/…`) and sign-in still answer |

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

<!-- example: set-default-limits -->
```bash
curl -sS -X PUT "$API/api/v1/kernel/limits" -H "Authorization: Bearer $TOKEN" \
  --json '{"limits":{"files.storage_bytes":1073741824,"auth.members":5,"kernel.api_requests":100000}}'
# save: VERSION=.data.version
```

<!-- example: change-default-limits -->
```bash
curl -sS -X PUT "$API/api/v1/kernel/limits" -H "Authorization: Bearer $TOKEN" \
  -H "If-Match: $VERSION" \
  --json '{"limits":{"files.storage_bytes":2147483648,"auth.members":10,"kernel.api_requests":100000}}'
```

<!-- example: my-usage -->
```bash
curl -sS "$API/api/v1/kernel/usage" -H "Authorization: Bearer $TOKEN"
```
