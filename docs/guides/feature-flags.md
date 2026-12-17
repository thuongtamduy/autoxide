# Feature flags

Read when: rolling a new feature out to some tenants or a share of users, or checking a flag in a module.

Flags are temporary experiments. What a tenant has **bought** is a plan feature ([plans](plans.md)): a flag never
unlocks what the plan withholds, and a plan never reads a flag.

## Rules

- A module declares each flag: key `<module>.<name>`, description, default.
- For a user, the first rule that applies wins:
  1. the **tenant's override** (on or off for every user of the tenant);
  2. the **rollout percentage** (0–100): a stable hash of key + user id picks one of 100 buckets, so a user always
     gets the same answer and raising the percentage never turns it off for anyone. Without a user (a background
     job) the tenant id is hashed: a share of tenants;
  3. the **platform-wide default**, else the declared default.
- Changes apply at once on the server that made them, on others within `AUTOXIDE_TENANCY_CACHE_SECONDS`. Events
  `kernel.feature_flag_changed` / `kernel.tenant_feature_flag_changed` go to the audit log.
- The server checks the flag on every call; hiding a feature in the interface is cosmetic.

| Who | Endpoint | Permission |
| --- | --- | --- |
| Any signed-in user: own flags (`{"key","enabled"}`, paged) | `GET /api/v1/me/feature-flags` | — |
| Tenant: every flag with default, platform state, `tenant_override` | `GET /api/v1/kernel/flags` | `kernel.flags.read` |
| Tenant: set / remove the override | `PUT` / `DELETE /api/v1/kernel/flags/{key}/tenant` | `kernel.flags.manage` at the tenant's root unit (a branch-only grant gets `403 org_out_of_scope`) |
| Platform staff: `enabled`, `rollout_percent` (both replace what is stored; `null` clears) | `PUT /api/v1/kernel/flags/{key}` | `kernel.flags.rollout`, platform tenant only (others get `403 tenant_platform_only`) |

An undeclared key answers `404 feature_flag_not_found`. MCP tools: `kernel.list_feature_flags`,
`kernel.set_tenant_feature_flag`, `kernel.remove_tenant_feature_flag`, `kernel.set_feature_flag_rollout`,
`kernel.list_my_feature_flags`.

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

<!-- example: my-flags -->
```bash
curl -sS "$API/api/v1/me/feature-flags" -H "Authorization: Bearer $TOKEN"
```

<!-- example: list-flags -->
```bash
curl -sS "$API/api/v1/kernel/flags" -H "Authorization: Bearer $TOKEN"
```

With a module that declares `notes.stats`:

```bash
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats/tenant" \
  -H "Authorization: Bearer $TOKEN" --json '{"enabled":true}'
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats" \
  -H "Authorization: Bearer $TOKEN" --json '{"rollout_percent":10}'
```

## In a module

Reference: `NOTE_STATS` in `modules/notes/src/service.rs` (types in `autoxide_kernel::unstable::flags`): declare with
`.flags([…])` in `manifest`, take `FeatureFlags` with `context.kernel()?` in `start`, then in the service
`flags.require(&FLAG, principal).await?` (off → `404 feature_flag_off`, as if the endpoint did not exist) or
`flags.enabled(&FLAG, principal).await?`.

- `Flag::new` is off by default; `.on_by_default()` for retiring a feature.
- Pass `&Principal` to roll out by user, `&TenantContext` (jobs, event handlers) by tenant.
- An undeclared key is an error (a typo fails a test). A key not `<module>.<name>` of the declaring module, or
  declared twice, stops the server at startup.
- Answers come from an in-memory cache: no query on a hot path once warm.
- When the experiment ends, delete the declaration and the checks; stored states of undeclared flags are ignored.
