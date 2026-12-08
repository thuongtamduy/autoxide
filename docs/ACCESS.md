# Access control

[Tiếng Việt](ACCESS.vi.md)

How Autoxide decides who may do what. Written for two readers: the **operator** who sets up roles, keys and
support access for a tenant, and the **module author** who declares permissions for a module. Everything here
matches the code on `develop`; a short list of things that are *not built yet* is at the end.

## 1. The model in one page

- A **permission** is a name, `<module>.<action>` (`notes.read`, `orders.refund`). Modules declare them; the
  kernel checks the names at start-up.
- A **role** is a named set of permissions, created by the tenant through the API. The only built-in role is
  `admin` (every permission, including ones added later; it cannot be edited or deleted, and it can only be
  assigned at the root unit).
- A **membership** gives a user roles at a node of the organization tree. A permission marked *scoped* can be
  given with a **scope** (depth): `own` (records you own), `unit` (this node), `subtree` (this node and below),
  `tenant` (everything). A permission that is not scoped is only granted at `tenant`. With `own` you read your
  records wherever they sit, but create, move, change or delete them only at this node and below.
- Permissions are **not** in the access token. The token carries identity only; roles, denies, conditions and
  key limits are loaded on every request, so a change applies to the next request.
- Every endpoint declares who may call it in OpenAPI (`x-permissions` or `x-public`), and a gate test checks
  the declaration (no token → 401, no permission → 403).
- REST, MCP and GraphQL run the **same service code** with the same `Principal`, so an AI agent can never do
  what the same permission cannot do over REST.

### How a request is decided

For each request the kernel builds a `Principal`:

1. Load the user's role permissions (one query).
2. Drop the grants of a membership whose **conditions** (IP, hours) do not hold, of a role that
   `requires_mfa` when the account has no MFA, and of a role the user is only *eligible* for and has not
   activated (see "Just-in-time roles").
3. Subtract the role **denies** (a deny beats every allow, `admin` included). A person entering another tenant
   (delegation, support grant) keeps the denies of every role they hold in their own tenant.
4. For an API key: intersect with the key's own permissions, then apply its unit fence, record fence and IP list.
5. Subtract what is outside the **guardrail** of the parent tenants.

Missing permission → 403 `permission_denied`. Its `reason` is one of `missing`, `denied_by_role`,
`outside_guardrail`, `read_only`, `outside_grant_scope`. A permission held back only because its role
`requires_mfa` and the account has no MFA yet → 403 `mfa_enrollment_required` instead (turning MFA on opens
it; not for delegation into a child tenant, which keeps `permission_denied`). Right permission but a record or unit outside its
scope → 403 `org_out_of_scope` (modules may turn this into a 404 so that a record's existence is not leaked,
as `notes` does).

Any `POST` on an endpoint that declares permissions needs an `Idempotency-Key` header (400
`idempotency_key_required` otherwise).

## 2. For operators

### Roles and memberships

| What | Endpoint (under `/api/v1/auth`) | Permission |
|---|---|---|
| Permission catalogue | `GET /permissions` | `auth.roles.read` |
| List / read roles | `GET /roles`, `GET /roles/{id}` | `auth.roles.read` |
| Create / change / delete a role | `POST /roles`, `PUT` / `DELETE /roles/{id}` | `auth.roles.manage` |
| Read / replace a user's memberships | `GET` / `PUT /users/{id}/memberships` | `auth.users.read` / `auth.roles.manage` |
| My memberships | `GET /me/memberships` | signed in |

A role body has `permissions`, `grants` (permission + scope) and `denies`; one permission can be in only one
of the three. A role name is lowercase letters, digits, `_` and `-`, starting with a letter. You can only give
a role whose permissions you hold yourself at least as widely (403 `auth.role_beyond_you`); to act on another
account (lock it, reset its MFA, revoke its keys) you must cover all of its permissions (403
`auth.target_has_more_permissions`). Removing a deny needs that permission at `tenant` depth. Moving a unit
(`POST /api/v1/organizations/units/{id}/move`) must not give the person moving it a permission on that unit or the
units below it that they do not hold there now (403 `organizations.move_widens_access`).

**Conditions.** A membership can carry `conditions`: `allowed_ips` (IPs or CIDR ranges, at most 50) and `hours`
(`days` 1–7, `from`, `to`, IANA `time_zone`). Every declared condition must hold, checked on each request
(sessions, API keys of the owner, OAuth). If one fails, the grants of that membership are simply dropped, so
the caller sees `permission_denied` with `reason: missing`. With an IP condition and an unknown client IP the
condition fails. An automation rule running as the user checks the `hours` at the time it runs (not
`allowed_ips`: a run has no client address); checks about a user rather than by them (assigning, mentioning,
an inviter or a SCIM token owner still holding a role) count the conditions as met. Platform staff entering a
tenant with a support grant must meet the conditions of their own memberships in the platform tenant. A user
with conditional memberships cannot give themselves roles or change their own conditions (403
`auth.own_conditions`).

### Guardrails (parent tenant limits, like an AWS SCP)

A parent tenant holding `auth.guardrails.manage` sets `max_permissions` for a child tenant with
`PUT /api/v1/auth/guardrails/{tenant_id}`; `GET` lists them, `DELETE` removes one, `GET /guardrails/applied`
shows what applies to you. The effective guardrail is the intersection of every guardrail on the path from
the root. A permission outside it cannot be given by any role of the child, `admin` included
(`permission_denied`, `reason: outside_guardrail`). It applies to every way in: sessions, API keys, delegation,
support access, and the viewer of an open "view as" session (checked again on each request). Single-tenant installs
have no guardrails. Granting a delegation needs the right to give its role (403 `auth.role_beyond_you`).

### API keys and scope

A key's permissions are the **intersection** of its own list and its owner's *current* permissions (same unit
and depth as the owner). If the owner loses a permission the key loses it on the next request.

- Created and rotated only by a signed-in person (an API key cannot make or rotate keys: 403
  `auth.api_key_cannot_create_keys`), who confirms with password, TOTP, passkey or a `reauth_token`. At most
  100 keys per person; every permission must be one the creator holds.
- **Expiry is mandatory**: omitted → the maximum, `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (default 365, 1–3650).
- `allowed_ips` (≤ 50 IPs/CIDRs): outside → 403 `network_not_allowed`, on REST and MCP.
- A key can be fenced to one unit (`org_id`) or to chosen records (`records`, ≤ 100 `{kind, id, relation}`),
  stored as shares for the key (see "Sharing a record"). A records-only key sees only those records everywhere.
- `POST /api/v1/auth/api-keys/{id}/rotate`: the new key inherits everything; the old one lives `overlap_hours`
  more (default 24, max 72, `0` = stop now).
- Setting `auth.api_keys.require_approval` makes new keys `pending` (401 `auth.api_key_pending`) until a person
  with `auth.api_keys.approve` approves (`POST /all-api-keys/{id}/approve`); an API key cannot approve.
- A key has a `kind`: `human` (default), `service` or `agent`. An endpoint marked `x-approval: agent` does not
  run for an agent key: it answers **202** with an approval request. A person holding one of the command's
  permissions approves it (`POST /api/v1/kernel/approvals/{id}/approve`); the agent then repeats the identical
  request with `Autoxide-Approval: <id>`. One approval = one run, valid 24 hours, for that credential only
  (409 `kernel.approval_invalid` otherwise). The approved run reaches no further than the agent did when it asked:
  if its owner was given a wider scope meanwhile, the command's permissions keep the scope that was approved. A
  command that also needs a second person answers 202 again with that second request: once it is approved, repeat
  the request naming both, comma-separated (`Autoxide-Approval: <agent request>, <second-person request>`, at most
  4 ids read); the agent's approval is not used up while the command waits, and resending before the second person
  decides answers 202 with the same request. MCP tools marked this way answer 403
  `approval_required`: call REST.

### AI agents and MCP

A tool declares its permission (`.requires(…)`), `tools/list` shows only tools you may call, and the full check
(including step-up) runs on every call. Tools marked `read_only` need only `read`-risk permissions
(`crates/app/src/e2e/access.rs` checks it for every tool). A read-only caller (support grant of scope `read`, view-as) gets 403
`read_only_access` on any tool that is not `read_only`.

### Step-up (re-confirm before sensitive actions)

A permission whose risk is `destructive` or `money`, or one the tenant marks, needs a **recent**
authentication: sign-in or `POST /api/v1/auth/me/reauth` (`method`: `password`, `totp`, `passkey`,
`email_link`, `phone_code`) within `AUTOXIDE_AUTH_STEP_UP_MINUTES` (default 15, 1–120). Otherwise 401
`step_up_required` with `WWW-Authenticate: Bearer error="insufficient_user_authentication", …, max_age=<s>`
(RFC 9470); retry with the access token `reauth` returns.

Risk `sensitive_data` alone does **not** ask: most such permissions are for *seeing* personal data, which people
do all day and OAuth clients (which never have a recent authentication) must still be able to do. Actions that
hand access to someone else ask explicitly in the service, for REST and MCP alike: approving an API key
(`auth.api_keys.approve`), deciding a module-raised approval (support access, role activation, two-person
commands), changing the support access mode, opening a view-as session, changing sensitive tenant settings
(`auth.step_up`, `auth.step_up_permissions`, `auth.api_keys.require_approval`, provider connections). An automation
rule never does these explicitly-asked actions (403 `step_up_not_automatable`). Approving any agent command also
needs step-up (the agent itself is never asked). Setting another user's first password
(`PUT /users/{id}/password`), turning off their two-step sign-in (`DELETE /users/{id}/mfa`), enabling a disabled
account (`PATCH /users/{id}`), creating a webhook endpoint or changing its `url` / `events` (it receives
personal data; `webhooks.manage` is `sensitive_data`) and changing `kernel.public_url` or a mail-link / domain setting (`auth.link.*`,
`auth.passkey_rp_id` — where reset and sign-in links open) ask too. To protect exports or reads too, add
their permissions to `auth.step_up_permissions`.

**Giving high-risk access needs step-up too** (the error names `auth.roles.grant`). A role is high-risk when it is
`admin` or holds a `destructive`, `money`, `sensitive_data` or tenant-marked permission, or the approver permission
of a two-person command (wider than for using it yourself: an accomplice account always passes step-up with its own
new session, so the check is at giving). Asked when a person: gives such a role
(`PUT /users/{id}/roles`, `PUT /users/{id}/memberships` — also as eligible, or changing its conditions or
eligibility), invites with it, adds or widens such a permission in a role or lifts a ban on one
(`PUT /roles/{id}`, even if nobody holds the role yet: SCIM and OIDC rules may point at it), drops `requires_mfa`
of such a role, deletes or takes away a role that bans such a permission, or sets its activation rule. SCIM group
mappings and tokens, OIDC providers, delegations, platform support grants and guardrails need a `destructive`
permission, so they always ask; SCIM syncs and OIDC sign-ins then follow the saved rules (no person to ask). A SCIM group mapping gives its role for good, so whoever sets one must be able to give the role with their lasting permissions, not through an activated eligible role (403 `auth.role_beyond_you`).
Sharing a record with a relation that carries such a permission asks too. Per-unit settings that loosen a
two-person control (`catalog.price_change_requires_second_person`, `orders.cash_variance_approval_minor`) need
step-up to change, and so does moving a unit while such settings exist (it changes inherited values). An automation-rule step calling a tool whose permission is `destructive`, `money` or
tenant-marked waits for a person's approval on every run.

Tenant settings (`PUT /api/v1/kernel/settings/{name}`, `kernel.settings.manage` at the root):
`auth.step_up` = `true` (default) / `multi_factor` (needs `acr = mfa`, TOTP or passkey) / `false`;
`auth.step_up_permissions` = extra permission names to protect. **API keys are not asked** — sensitive work by
an agent goes through the approval above; keep `kernel.settings.manage` away from keys. `false` switches the
question off for every caller of the tenant, OAuth clients included; while it is on, an OAuth client (which never
has a recent sign-in) cannot do these actions — do them in a signed-in session. With
`auth.api_keys.require_approval` on, a key made by someone holding `auth.api_keys.approve` works at once only when
their session would pass step-up (as for approving); otherwise it waits for approval.

### Field-level access (personal data)

Response fields are classified in OpenAPI with `x-data-class` (`personal`, `sensitive`, `financial`). Without
`<module>.read_personal` the **service** returns them masked (`a•••@example.com`, `090•••567`, `•••`), so REST,
MCP and GraphQL agree; you always see your own data unmasked. Filtering or sorting on a classified field needs
the same permission. Today `read_personal` exists in `auth`, `comments`, `forms` and `newsletter`; in `forms` it is
granted per unit and unmasks only submissions of forms at the units it reaches. If you hold it but the tenant asks for
a recent sign-in to use it and your session is too old, you get `401 step_up_required`, never a silently masked
answer. A masked body carries its own `ETag` (`"…-masked"`); `If-Match` accepts it. Reading `sensitive` fields of form
submissions writes the event `kernel.sensitive_data_read` (module, kind, ids, fields). Events whose payload carries
personal data list a `personal_permission` in `GET /api/v1/kernel/modules`: a webhook endpoint subscribes to them only
when its creator holds it, and they are never streamed.

### Sharing a record (with an expiry)

A module that declares a shareable kind lets people share one record with a user, a role or a unit (and, when
creating a key, with a key). A share extends *which records* a permission reaches; it never adds a permission,
and a deny or a guardrail still wins. You can only share what you hold on that record (403
`kernel.share_escalation`). Endpoints under `/api/v1/kernel`: `GET /shares/kinds`, `GET` / `POST /shares`,
`DELETE /shares/{id}` (MCP: `list_share_kinds`, `list_shares`, `share_record`, `revoke_share`). `expires_at`
must be in the future; an expired share stops working at once. Sharing with yourself, a role you hold or your
own unit is cut to your activation's end, and is refused (403 `kernel.share_self_temporary`) if part of your
permissions have IP/hour conditions. Events: `kernel.share_granted`, `kernel.share_revoked`.

### Just-in-time roles and emergency accounts

Give a user a role as **eligible** (`eligible_role_ids` in the membership): it grants nothing until activated.

- `PUT /roles/{id}/activation` (`auth.roles.manage`) sets the rule: `max_minutes` (1–1440) and
  `requires_approval`.
- The user activates: `POST /me/role-activations` `{role_id, org_id, reason (10–500 chars), minutes}`. Session
  only, with step-up. 201 `active`, or `pending` when approval is required; another person with
  `auth.roles.manage` approves in `/kernel/approvals`. Pending lapses after 24 hours.
- Ends by itself: the permission drops at `expires_at` on the next request; the job `auth.role_activation_sweep`
  (every 5 minutes) records it. `DELETE /me/role-activations/{id}` ends it early.
- **Emergency account**: `PUT /users/{id}/emergency` (`auth.users.manage`, step-up) marks a staff account that
  holds `admin` at the root; each sign-in writes `auth.emergency_sign_in`. The code only writes the event;
  telling every admin needs a listener (see "Not built yet").

### Two-person commands and conflicting permissions

A module can declare a command that needs a second person. A tenant with `kernel.settings.manage` sets the
amount above which it does, per command and currency: `PUT /api/v1/kernel/dual-control/thresholds`
`{command, currency, amount_minor, effective_from?}` (step-up); `GET /api/v1/kernel/dual-control` lists them.
Raising a threshold takes effect only ≥ 24 hours later (422 `too_soon`); no threshold set = no second person
needed; `amount_minor = 0` = every amount. The requester cannot approve (403 `kernel.approval_self`). Pairs of
permissions a module marks as conflicting do not block: saving a role that holds both returns a `conflicts`
warning in the response (only permissions the role grants count, not ones it denies; the `reason` follows
`Accept-Language`).

**Approvals inbox** (`/api/v1/kernel/approvals`, `GET`, `GET /{id}`, `POST /{id}/approve|reject`): only a signed-in
person decides (not a key or agent); the decider holds every one of the command's permissions the agent holds, at least as
widely as the requester (403 `kernel.approval_out_of_scope` otherwise) — one grant covering each of the agent's grants, or
several `unit` / `subtree` grants covering every unit of its branch together; `subtree` at the tenant's root covers
the whole tenant; an `own` grant means the agent owner's records at every unit, so only the same person's `own`
at that unit, or a reach over the whole tree, covers it. Module-raised requests (role activation, two-person,
support access) need a person of the same tenant, entered directly, with step-up; a role activation or a support
request is checked against the permissions the approver held when deciding (guardrail and membership conditions of that request
applied).

## 3. Platform staff entering a tenant's data

Platform staff reach a tenant only through a **support grant** (`basis = support`, or `legal_request` for an
authority's order). The tenant chooses the mode (table `auth_support_policy`, one row per tenant):

| Mode | Meaning |
|---|---|
| `disabled` | `support` grants do not work (403 `auth.support_access_disabled`); `legal_request` still does |
| `per_request` (**default**, also for tenants with no row) | staff send a request; a person of the tenant approves; a direct grant → 409 `auth.support_request_required` |
| `standing` | staff with `auth.support.grant` can grant directly, up to `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` (default 8, 1–72); requests still work |

- Read or change the mode: `GET` / `PUT /api/v1/auth/support-access/mode` (`auth.support_access.read` /
  `auth.support_access.manage`). Changing needs a person of the tenant signed in themselves (403
  `auth.support_owner_only`), holding it at the root, with step-up; the event `auth.support_access_mode_changed`
  records it. Switching to `disabled` revokes live `support` grants and cancels pending requests; a grant made
  before the latest change never comes back.
- **Request**: `POST /api/v1/auth/support-requests` (`auth.support.request`, platform tenant only)
  `{tenant_id, role_id, scope, hours (1–4, fixed), reason (10–500), ticket_reference? (≤ 64)}`. The requester
  can only ask for a role whose permissions they all hold at the root of the platform tenant, at least as widely
  as the role gives them (a permission held only in one branch is not enough; the same rule for a direct grant). It
  waits 24 hours; `GET /support-requests[/{id}]`,
  `POST /support-requests/{id}/cancel` (only the requester; 409 `auth.support_request_closed`).
- **Approval**: the tenant sees an approval request of kind `auth.support_access` in `/kernel/approvals`;
  deciding needs `auth.support_access.approve` at the root and step-up. Approved → a grant with the asked
  scope and hours; the permissions of the role are frozen at grant time.
- **Scope `read`**: only `read`-risk permissions of the role remain, and every method except `GET`, `HEAD`,
  `OPTIONS`, plus every non-`read_only` MCP tool, is refused before the handler: 403 `read_only_access`.
- **`legal_request`**: `POST /api/v1/auth/support-grants` with a required `legal_reference`, any mode, scope
  `read` when `withhold_notice = true` (the grant, its events and its request log are then hidden from the
  tenant until `POST /support-grants/{id}/disclose`). The tenant cannot revoke it (403
  `auth.support_grant_legal_request`). This mechanism is an AI review of 03/12/2026 (law texts to be checked
  against the originals by a person with legal expertise).
- The tenant sees `GET /api/v1/auth/support-access` and revokes with `DELETE /support-access/{id}`
  (`auth.support_access.revoke`), effective on the next request. Each use writes the staff member's own id to
  the request log with `actor_kind = support`.

### View as a user (read-only)

For debugging permissions and screens. **Never acts for the user.** `POST /api/v1/auth/view-as`
`{target_user_id, consent_code?}` (`auth.view_as`, step-up, signed-in session) → 201 `{token, session_id,
expires_at, target}`. The token is a JWT with `sub` = the viewed user and `act.sub` = the viewer, no refresh
token, at most **30 minutes**, re-checked against `auth_view_as_sessions` on each request (401
`auth.view_as_session_ended` once it ends). End it with `DELETE /api/v1/auth/view-as/current`.

| Viewed user | Condition |
|---|---|
| Staff of the same tenant | the viewer covers all their permissions (403 `auth.target_has_more_permissions`); never the owner, a holder of `admin` at the root (403 `auth.view_as_owner`) |
| A customer | the customer made a consent code: `POST /api/v1/auth/me/view-as-consent` → 6 digits, 30 minutes, single use, stored hashed; 5 wrong tries kill it; `DELETE /me/view-as-consent` withdraws it and ends open sessions (403 `auth.view_as_consent_required`, `auth.view_as_consent_invalid`) |
| Any, viewer is platform staff | only inside a live `support` grant; not under `legal_request` (403 `auth.view_as_legal_request`) |

Not from an API key, from inside another view-as session, from a read-only grant or a delegation (403
`auth.view_as_not_allowed`); not yourself (403 `auth.view_as_self`). The viewed session is read-only at the
kernel (REST and MCP, same 403 `read_only_access`); the only write allowed is ending the session. Events:
`auth.view_as_started`, `auth.view_as_ended`, `auth.view_as_consent_issued`.

## 4. For module authors

Declare permissions once, use them in three places.

```rust
// permissions.rs — see modules/notes/src/permissions.rs
pub(crate) const NOTES_READ: Permission =
    Permission::new("notes.read", "See the notes in your scope.").scoped();
pub(crate) const NOTES_WRITE: Permission =
    Permission::new("notes.write", "Create, change and delete the notes in your scope.").scoped();
```

1. **Manifest**: `Manifest::new(…).permissions(all())` (`modules/notes/src/lib.rs`). Optionally
   `.conflicts([PermissionConflict::new(&A, &B, "why")])` and
   `.dual_control([DualControl::new("module.command", "description", &APPROVER).above_threshold()])`.
2. **Endpoint**: `#[endpoint(get, path = "/", permission = "notes.read", …)]`. `permission = ["a.x", "b.y"]` =
   any one of them; `signed_in` = any signed-in user; `public` = no sign-in; `approval = "agent"` = agents get
   202. Missing the declaration is a compile error. The handler takes `principal: Principal`; its doc says
   which permission it needs.
3. **Service**: the real check, shared by REST and MCP. `principal.require(&NOTES_WRITE)?` (any depth);
   `require_at` / `require_write_at(db, &P, org)` for a unit; `scope_on(…)` for lists (SQL condition from the
   same rules as the per-record check, so a list always equals the per-record answers); `require_on(…)` for one
   record (includes shares). `notes/src/service.rs` shows the pattern (it maps `org_out_of_scope` to 404).
4. **MCP tool**: `.requires(NOTES_READ)`, plus `.read_only()` for reads. Tools call the same service.

**Risk**: `Permission::with_risk(Risk::…)` (`read`, `write`, `destructive`, `sensitive_data`, `money`); the
default comes from the name (`….read` → `read`, otherwise `write`). `destructive` and `money` trigger step-up;
for a `sensitive_data` action that hands out access, call `principal.require_fresh(&PERMISSION)?` in the service.

**Field classes**: `#[schema(extensions(("x-data-class" = json!("personal"))))]` on a field; mask it in the
service when the caller lacks `<module>.read_personal` — ask `principal.sees_personal(&READ_PERSONAL)?`
(`sees_personal_at` for data at a unit) — with `autoxide_kernel::privacy` (`mask_email`, `mask_phone`, `mask_url`,
`mask_text`; `SensitiveReads::record` for the audit event), never in the handler; wrap a masked `Tagged` in
`version::Masked`. An event whose payload holds personal data declares `EventInfo::personal(READ_PERSONAL)`.

**Shares**: `ShareKind::new("notes.note", NOTES_WRITE, &[ShareRelation::new("viewer", &[NOTES_READ]), ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE])])`,
registered with `StartContext::shareable(kind, target)` in `start`; `ShareTarget` reads with `read_latest()`.
`Principal::grants()` returns no grant for a fenced permission of an API key "for selected records only", so a module
listing by grants instead of `scope_on` fails closed (it still applies the key's unit fence itself).

**Two-person command**: in the service call `unstable::approvals::second_person(…)` with a
`SecondPersonCheck`; it returns `NotNeeded`, `Pending(id)` or `Approved`. No product module uses it yet.

## 5. Error codes

Stable `code`s (all in [`error-codes.md`](error-codes.md) with English and Vietnamese text; the one place to look
up a code).

| Code | HTTP | When |
|---|---|---|
| `permission_denied` | 403 | missing permission; `reason` as in "How a request is decided" |
| `mfa_enrollment_required` | 403 | the permission comes from a role that `requires_mfa` and the account has no MFA yet |
| `org_out_of_scope` | 403 | right permission, unit outside its scope |
| `step_up_required` | 401 | sensitive permission, no recent authentication |
| `step_up_not_automatable` | 403 | an automation rule tried an action that needs a person who just re-confirmed |
| `network_not_allowed` | 403 | API key used from an address outside `allowed_ips` |
| `read_only_access` | 403 | read-only support grant or view-as tried a change |
| `approval_required` | 403 | agent called an MCP tool that needs a person |
| `idempotency_key_required` | 400 | `POST` without `Idempotency-Key` |
| `auth.api_key_expired` / `auth.api_key_pending` / `auth.invalid_api_key` | 401 | key expired / awaiting approval / unknown |
| `auth.api_key_cannot_create_keys` / `…cannot_approve_keys` | 403 | a key tried to manage keys |
| `auth.role_beyond_you`, `auth.target_has_more_permissions`, `auth.own_conditions`, `organizations.move_widens_access` | 403 | giving or acting beyond what you hold |
| `auth.role_not_eligible`, `auth.role_activation_exists`, `auth.own_eligible_role` | 403 / 409 | role activation rules |
| `kernel.approval_self` / `…_invalid` / `…_forbidden` / `…_decided` | 403 / 409 | approval rules (also the two-person command) |
| `kernel.share_escalation`, `…_self_temporary`, `…_kind_unknown`, `…_object_not_found`, `…_not_found`, `…_busy` | 403 / 404 / 409 | sharing |
| `auth.support_access_disabled`, `auth.support_request_required`, `auth.support_request_closed`, `auth.support_duration_exceeded`, `auth.support_owner_only`, `auth.support_platform_only`, `auth.support_grant_legal_request` | 403 / 409 / 422 | support access |
| `auth.view_as_*` | 401 / 403 | view-as (self, owner, consent, legal request, not allowed, session ended) |

## 6. Not built yet (do not rely on these)

- Simulating a role, "who can access this record", unused-permission report, periodic access reviews, the
  OpenID AuthZEN endpoint, `on_behalf_of` for agents, a permission-decision cache and the
  `access_denied_total` metric (all after 1.0). `POST /api/v1/me/can` exists but explains only
  `missing_permission`, module off, plan and quota.
- `Autoxide-View-As` response header, dropping `secret` fields in view-as, notifying the viewed user or the
  tenant's admins of a support request or an emergency sign-in (the events exist; no listener yet).
- Request-log columns tying a row to a support grant or view-as session; `GET /support-access/{id}/requests`.
- A `read_financial` permission (no module declares one).

Known limits worth knowing: a conditional membership's IP/hour check does not apply to jobs; deleting a unit does not remove shares to it; step-up is
not asked for risk `sensitive_data` by itself (actions that hand out access ask it explicitly; see Step-up).
