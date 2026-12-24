# Plans and limits for tenants

Read when: limiting what a tenant may use (modules, features, storage, staff, monthly requests), or handling a
"limit used up" answer.

## Rules

- **No plan, no limits.** A tenant with no plan and no default plan is unlimited. The platform tenant is never
  limited and cannot be put on a plan (`409 plan_platform_tenant`).
- **Permissions:** platform-tenant account with `kernel.plans.manage` (write) / `kernel.plans.read`; the `admin` role
  has both. A tenant reads its own plan and usage with `kernel.usage.read` (`GET /api/v1/kernel/plan`).
- **Limits** are declared by modules (`files.storage_bytes`, `auth.members`, `kernel.api_requests`…), each with a
  kind: `count` (records), `amount` (in use), `metered` (per month). `GET /api/v1/kernel/modules` lists them.
- **A plan** (`/api/v1/kernel/plans`): `modules` and `features` default to `["*"]` (including what modules add
  later); `limits` maps key → level, `null` = unlimited. A key the plan does not list does not limit, except limits
  with a server default (`kernel.sandboxes`, `kernel.api_rate_per_minute`) which keep it. Unknown keys or modules,
  negative levels: `422` listing every problem.
- **Changing a plan:** `PATCH /api/v1/kernel/plans/{id or code}` with `If-Match`; `limits` replaces the whole map.
  `"is_default": true` makes it the plan of every tenant without one. `DELETE` is refused while a tenant uses it
  (`409 plan_in_use`) and takes `If-Match` too.
- **Assigning:** `PUT /api/v1/kernel/tenants/{tenant}/plan` (needs `AUTOXIDE_TENANCY_MODE=multi`); its `limits`
  override the plan's per key. The answer shows each limit's `max` and `used`. Existing usage counts at once: a
  tenant over a new level keeps its data but cannot add more. `DELETE` falls back to the default plan, or none.
- **Changes apply** at once on the server that made them, on others within `AUTOXIDE_TENANCY_CACHE_SECONDS`. A job
  every 10 minutes releases reservations left by crashed requests and recounts usage.
- **Billing:** built-in plans have no prices or payments. A billing module may publish `dyn Entitlements`; the kernel
  then uses it and the plans API is not served.
- **MCP:** `kernel.list_plans`, `kernel.create_plan`, `kernel.update_plan`, `kernel.delete_plan`,
  `kernel.set_tenant_plan`, `kernel.get_tenant_plan`, `kernel.remove_tenant_plan`, `kernel.my_plan`.

## What a tenant gets when a limit is used up

| Answer | When | What to do |
| --- | --- | --- |
| `403 limit_exceeded` (`limit`, `used`, `max`) | `count` / `amount` limit | Free some up or move to a bigger plan |
| `429 quota_exhausted` + `Retry-After` | `metered` limit (e.g. `kernel.api_requests`) | Wait; resets on the 1st (UTC). Counted per server and summed each minute, so a tenant may go slightly over. Core endpoints (`/api/v1/kernel/…`) and sign-in still answer |
| `403 module_not_enabled` / `feature_not_enabled` | The plan leaves it out | Foundation modules (`auth`, `files`…) are always on |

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

<!-- example: create-plan -->
```bash
curl -sS "$API/api/v1/kernel/plans" -H "Authorization: Bearer $TOKEN" \
  --json '{"code":"starter","name":"Starter","limits":{"files.storage_bytes":1073741824,"auth.members":5,"kernel.api_requests":100000}}'
# expect: 201
```

<!-- example: read-plan -->
```bash
curl -sS "$API/api/v1/kernel/plans/starter" -H "Authorization: Bearer $TOKEN"
# save: ETAG=header:etag
```

<!-- example: change-plan -->
```bash
curl -sS -X PATCH "$API/api/v1/kernel/plans/starter" -H "Authorization: Bearer $TOKEN" \
  -H "If-Match: $ETAG" \
  --json '{"limits":{"files.storage_bytes":2147483648,"auth.members":10,"kernel.api_requests":100000}}'
```

<!-- example: my-plan -->
```bash
curl -sS "$API/api/v1/kernel/plan" -H "Authorization: Bearer $TOKEN"
```

With several tenants:

```bash
curl -sS -X PUT "$API/api/v1/kernel/tenants/acme/plan" -H "Authorization: Bearer $TOKEN" \
  --json '{"plan":"starter","limits":{"auth.members":50}}'
```
