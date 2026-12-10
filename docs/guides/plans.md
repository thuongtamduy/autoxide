# Plans and limits for tenants

A plan says what a tenant may use: which modules, which features, and how much of each limit (storage,
staff, API requests per month…). Plans are data: platform staff create them through the API, put a tenant
on one, and give a tenant its own levels when it needs more (or less). The core enforces them; nothing to
install.

Vietnamese: [`plans.vi.md`](plans.vi.md).

What happens without plans: **nothing is limited**. A tenant with no plan assigned, when there is no default
plan, uses everything without limits — exactly as an installation with one tenant. The platform tenant (the
operator's own) is never limited, so you cannot lock yourself out.

You need an account of the platform tenant with `kernel.plans.manage` (create, change, assign) or
`kernel.plans.read` (look); the `admin` role has both.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## See which limits exist

Every module declares its limits (`files.storage_bytes`, `auth.members`, `kernel.api_requests`…) with a
description, a kind (`count` of records, `amount` in use in a unit, `metered` per month) and the module.
They are listed by the module catalog:

<!-- example: list-limits -->
```bash
curl -sS "$API/api/v1/kernel/modules" -H "Authorization: Bearer $TOKEN"
```

## Create a plan

`modules` and `features` default to `["*"]` (everything, including what modules add later). `limits` gives
a level per key; `null` means unlimited. **A limit the plan does not list does not limit the tenant** (a
limit with a server default, such as `kernel.sandboxes` = 1 or `kernel.api_rate_per_minute`, keeps that
default).

<!-- example: create-plan -->
```bash
curl -sS "$API/api/v1/kernel/plans" -H "Authorization: Bearer $TOKEN" \
  --json '{"code":"starter","name":"Starter","limits":{"files.storage_bytes":1073741824,"auth.members":5,"kernel.api_requests":100000}}'
# expect: 201
```

An unknown key, a negative level or an unknown module is refused with `422` listing every problem.

<!-- example: list-plans -->
```bash
curl -sS "$API/api/v1/kernel/plans" -H "Authorization: Bearer $TOKEN"
```

Change a plan with `PATCH /api/v1/kernel/plans/{id or code}`; send the `ETag` you read in `If-Match`.
`limits` replaces every level, so send the whole map:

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

`"is_default": true` makes a plan the one of every tenant without a plan assigned (the previous default stops
being one). Delete a plan with `DELETE /api/v1/kernel/plans/{id or code}`; it is refused (`409 plan_in_use`)
while a tenant is on it.

## Put a tenant on a plan

This needs several tenants (`AUTOXIDE_TENANCY_MODE=multi`). `limits` holds the tenant's own levels: they
replace the plan's for the keys listed.

```bash
curl -sS -X PUT "$API/api/v1/kernel/tenants/acme/plan" -H "Authorization: Bearer $TOKEN" \
  --json '{"plan":"starter","limits":{"auth.members":50}}'
```

The answer is the tenant's plan and every limit with its level (`max`) and what is used (`used`). What the
tenant already had is counted at once (files already stored, staff already there): a tenant over a new level
keeps its data but cannot add more until it is under the level again. `GET /api/v1/kernel/tenants/acme/plan`
shows the same; `DELETE` takes the tenant off its plan (it gets the default plan, or no limits). The platform
tenant cannot be put on a plan (`409 plan_platform_tenant`).

## What a tenant sees

Anyone with `kernel.usage.read` in a tenant reads their own plan and usage:

<!-- example: my-plan -->
```bash
curl -sS "$API/api/v1/kernel/plan" -H "Authorization: Bearer $TOKEN"
```

When a limit is used up the API answers:

- `403 limit_exceeded` for a `count` or `amount` limit (with `limit`, `used`, `max`): free some up, or move
  to a bigger plan;
- `429 quota_exhausted` with `Retry-After` for a `metered` limit such as `kernel.api_requests` (requests are
  counted on each server and added up every minute, so a tenant can go a little over before it is stopped);
  the month starts again on the 1st (UTC). Every module is stopped, foundations included; the core's own
  endpoints (`/api/v1/kernel/…`, such as the plan and the menu) keep answering, and signing in is not counted;
- `403 module_not_enabled` / `feature_not_enabled` when the plan leaves the module or feature out (foundation
  modules such as `auth` and `files` are always on).

## How fast changes apply

A change applies at once on the server that made it, and on the others within
`AUTOXIDE_TENANCY_CACHE_SECONDS` (the tenant cache's lifetime). A background job every 10 minutes gives back
reservations a crashed request left behind and recounts usage against the modules' real data.

With MCP, the same operations are the tools `kernel.list_plans`, `kernel.create_plan`, `kernel.update_plan`,
`kernel.delete_plan`, `kernel.set_tenant_plan`, `kernel.get_tenant_plan`, `kernel.remove_tenant_plan` and
`kernel.my_plan`.

## Billing of your own

The built-in plans have no prices, payments or renewals. A billing module of your own (in its own repository)
can publish `dyn Entitlements`; the kernel then uses it instead, and the plans API above is not served.
