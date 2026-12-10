# Feature flags: rolling out a new feature step by step

A feature flag turns a new feature on for a few tenants, or for a share of users, before everyone gets it. When the
feature has proven itself, the flag goes away and the feature stays (or the feature goes away with it). Flags are
**experiments**, temporary by design. What a tenant has **bought** is a plan feature ([plans](plans.md)): a flag
never unlocks what the plan withholds, and a plan never reads a flag.

Vietnamese: [`feature-flags.vi.md`](feature-flags.vi.md).

## How a flag is decided

Each flag is declared by a module with a key (`<module>.<name>`, e.g. `notes.stats`), a description and a default.
For a given user, the first rule that applies wins:

1. **The tenant's override.** The tenant's administrators turned the flag on (or off) for every user of their
   tenant.
2. **The rollout percentage.** Platform staff set a share of users, 0 to 100. A stable hash of the flag key and the
   user id puts each user in one of 100 buckets: the same user always gets the same answer, and raising the
   percentage never turns the flag off for anyone it was on for. A check made for a tenant with no user (a
   background job) uses the tenant id instead, so the share is a share of tenants.
3. **The platform-wide default** set by platform staff, else the **declared default**.

Changes take effect at once on the server that made them, on other servers within
`AUTOXIDE_TENANCY_CACHE_SECONDS`. Every change is recorded as an event (`kernel.feature_flag_changed`,
`kernel.tenant_feature_flag_changed`) that the audit log keeps.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Show or hide a feature in your app

Any signed-in user reads their own flags. Hide what is off; the server checks the flag again on every call, so
hiding is only for the interface.

<!-- example: my-flags -->
```bash
curl -sS "$API/api/v1/me/feature-flags" -H "Authorization: Bearer $TOKEN"
```

Each item is `{"key": "notes.stats", "enabled": true}`; the list is paged like every list (`limit`, `cursor`).

## See the flags of your tenant

`kernel.flags.read` lists every declared flag with its description, the declared default, the platform-wide
state (`enabled`, `rollout_percent`) and your tenant's override (`tenant_override`, `null` when none):

<!-- example: list-flags -->
```bash
curl -sS "$API/api/v1/kernel/flags" -H "Authorization: Bearer $TOKEN"
```

## Turn a flag on or off for your tenant

With `kernel.flags.manage` at your tenant's root unit, turn a flag on (or off) for every user of your tenant. A
grant held only in a branch, or under a branch fence, gets 403 `org_out_of_scope`: the override changes the whole
tenant. The override wins over the platform-wide rollout; remove it to follow the rollout again:

```bash
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats/tenant" \
  -H "Authorization: Bearer $TOKEN" --json '{"enabled":true}'
curl -sS -X DELETE "$API/api/v1/kernel/flags/notes.stats/tenant" -H "Authorization: Bearer $TOKEN"
```

An override only ever changes your own tenant. A flag no installed module declares answers `404`
`feature_flag_not_found`.

## Roll out to a share of users (platform staff)

An account of the platform tenant with `kernel.flags.rollout` sets the platform-wide state. Start small, then
raise the percentage; set `enabled` to change the default for everyone. Both fields replace what is stored, and
`null` clears:

```bash
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats" \
  -H "Authorization: Bearer $TOKEN" --json '{"rollout_percent":10}'
curl -sS -X PUT "$API/api/v1/kernel/flags/notes.stats" \
  -H "Authorization: Bearer $TOKEN" --json '{"enabled":true,"rollout_percent":null}'
```

An administrator of another tenant gets `403` `tenant_platform_only`, even with the permission.

The same operations are MCP tools: `kernel.list_feature_flags`, `kernel.set_tenant_feature_flag`,
`kernel.remove_tenant_feature_flag`, `kernel.set_feature_flag_rollout` and `kernel.list_my_feature_flags`.

## Declare and check a flag in a module (for developers)

Declare the flag in the manifest, take the handle in `start`, and ask in the service. The sample module `notes`
does exactly this for its experimental endpoint `GET /api/v1/notes/{id}/stats` (`modules/notes/src/service.rs`):

```rust
use autoxide_kernel::unstable::flags::{FeatureFlags, Flag};

pub(crate) const NOTE_STATS: Flag = Flag::new(
    "notes.stats",
    "Experimental: word and character counts of a note at `GET /api/v1/notes/{id}/stats`.",
);

// In `manifest`:  .flags([NOTE_STATS])
// In `start`:     let flags: FeatureFlags = context.kernel()?;

// In the service: on for this caller, or 404 `feature_flag_off` as if the endpoint did not exist.
flags.require(&NOTE_STATS, principal).await?;
// Or branch on it:
if flags.enabled(&NOTE_STATS, principal).await? { /* new behaviour */ }
```

- `Flag::new` is off unless turned on; `.on_by_default()` makes it on unless turned off (retiring a feature).
- Pass a `&Principal` to roll out by user, or a `&TenantContext` (a job, an event handler) to roll out by tenant.
- Asking about a flag no module declares is an error, so a typo fails a test instead of answering "off". A key that
  is not `<module>.<name>` of the declaring module, or one declared twice, stops the server at startup.
- The answer comes from an in-memory cache: checking a flag on a hot path costs no query once warm.
- Remove the flag when the experiment is over: delete the declaration and the checks. Stored states of a flag no
  module declares any more are ignored.
