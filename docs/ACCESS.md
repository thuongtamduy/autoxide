# Access control

Who may do what. Limits of what exists: [Known limits](#6-known-limits). Every error code:
[`error-codes.md`](error-codes.md).

## 1. The model in one page

- **Permission** `<module>.<action>` (`notes.read`): declared by modules, names checked at start-up.
- **Role**: named set of permissions, made by the tenant via the API. Only built-in role: `admin` (every permission,
  future ones too; not editable or deletable; assigned only at the root unit).
- **Membership**: roles for a user at a node of the organization tree. A *scoped* permission takes a depth: `own`
  (records you own; read anywhere, but create / move / change / delete only at this node and below), `unit`,
  `subtree`, `tenant`. Unscoped permissions are granted only at `tenant`. A kind of record with no owner acts at
  `own` as at `unit`: webhook endpoints are a unit's configuration, so `webhooks.manage` at `own` manages every
  endpoint of that unit (the person an endpoint answers to is not its owner in this sense).
- The access token carries identity only: roles, denies, conditions and key limits load per request, so changes apply
  to the next request.
- Every endpoint declares `x-permissions` or `x-public` in OpenAPI; a gate test checks it (no token → 401, no
  permission → 403). REST and MCP run the **same service code** with the same `Principal`: an agent can never
  do what the same permission cannot do over REST.

### How a request is decided

1. Load the user's role permissions (one query).
2. Drop grants of a membership whose **conditions** fail, of a role that `requires_mfa` when the account has no MFA,
   and of an *eligible* role not activated. The built-in `admin` role requires MFA by default; the tenant setting
   `auth.require_mfa` = `true` treats every role of a staff account as `requires_mfa` (end users and service accounts
   excepted).
3. Subtract role **denies** (beat every allow, `admin` included). Platform staff who enter a tenant (support grant)
   keep the denies of every role they hold in the platform tenant.
4. API key: intersect with the key's permissions; apply its unit fence, record fence and IP list.

Results: missing → 403 `permission_denied` with `reason` `missing` / `denied_by_role` / `read_only` /
`outside_grant_scope`; held back only by `requires_mfa` → 403 `mfa_enrollment_required`; record or unit outside scope →
403 `org_out_of_scope` (a module may answer 404 to hide existence, as `notes` does). A `POST` to an endpoint with permissions needs `Idempotency-Key` (400
`idempotency_key_required`).

## 2. For operators

### Roles and memberships

Under `/api/v1/auth`: `GET /permissions`, `GET /roles[/{id}]` (`auth.roles.read`); `POST /roles`,
`PUT` / `DELETE /roles/{id}` (`auth.roles.manage`); `GET` / `PUT /users/{id}/memberships` (`auth.users.read` /
`auth.roles.manage`); `GET /me/memberships` (signed in).

- A role has `permissions`, `grants` (permission + scope) and `denies`, each permission in one of them. Name:
  lowercase letters, digits, `_`, `-`, starting with a letter.
- You give only roles whose permissions you hold at least as widely (403 `auth.role_beyond_you`); acting on an account
  (lock, reset MFA, revoke keys) needs covering all its permissions (403 `auth.target_has_more_permissions`); removing
  a deny needs that permission at `tenant`; moving a unit must not widen the mover's access there or below (403
  `organizations.move_widens_access`).
- Access is checked again when the command writes: an account given more permissions meanwhile answers 403
  `auth.target_has_more_permissions`; if your own access was reduced meanwhile (a role taken away, your account locked) the
  command changes nothing and answers 409 `auth.access_changed`: send it again.
- Turning a role's `requires_mfa` on or off needs being able to give that role at the root unit (403
  `auth.role_beyond_you`): on takes its permissions from holders without MFA, off gives them back. For `admin`, on also
  needs one active administrator with MFA whose `admin` membership has no conditions (409
  `auth.admin_needs_second_factor`). Setting `auth.require_mfa` to `true` needs the same, unless `admin` already requires
  MFA or the tenant has no administrator yet.
- The last active administrator cannot be taken away (409 `auth.last_admin`), and while `admin` requires MFA (its
  `requires_mfa` or `auth.require_mfa`) neither can the last one with MFA and no conditions (409
  `auth.admin_needs_second_factor`): removing their last second factor, disabling or deleting them, changing their
  roles, memberships or conditions, banning a permission in a role they hold. Add a second factor or a second such
  administrator first. If that person lost their device, the server operator runs `autoxide user reset-mfa` or
  `autoxide user remove-passkeys` (never refused).

**A key bound to a unit** (`org_id`) reaches only accounts that have a role and hold all their roles in that unit or below it:

| Account or command | Answer to the key |
|---|---|
| Lists and counts (users, service accounts, memberships, every API key, OAuth approvals, the members export) | only those accounts |
| Reading another account | 403 `org_out_of_scope` |
| The name of another account as the actor of a change (audit log, its export, recent activity, a record's history) | `null` / `—`, as for a deleted account; the id stays |
| Acting on another account or its keys, giving it roles | 403 `auth.target_has_more_permissions` |
| What belongs to the whole tenant: end users, creating an account or a role, changing or deleting a role, its activation rule, emergency accounts, deleting an OIDC provider, support access (both sides) | 403 `org_out_of_scope` |

An id that does not exist gets the same 403, so the key cannot probe for accounts. A command that changes an account checks
this again under lock when it writes: an account that leaves the unit meanwhile, alone or because the unit moves, is refused too. An account without a role belongs
to the whole tenant; to bring someone into the unit, the key sends an invitation. A key bound to the root unit has no
such limit.

**Conditions** on a membership: `allowed_ips` (IPs / CIDRs, ≤ 50) and `hours` (`days` 1–7, `from`, `to`, IANA
`time_zone`). All must hold on each request (sessions, the owner's API keys, OAuth); a failure just drops that
membership's grants (`reason: missing`); an unknown client IP fails. An automation rule running as the user checks
`hours` at run time, not `allowed_ips`. Checks *about* a user (an inviter) count conditions as
met. Platform staff on a support grant must meet their own platform memberships' conditions. A user with conditional
memberships cannot give themselves roles or change their conditions (403 `auth.own_conditions`).

### API keys and scope

Create / use / revoke / rate limits: [`guides/api-keys.md`](guides/api-keys.md).

- Permissions = the key's list ∩ the owner's **current** permissions (same unit and depth), re-read per request.
- Only a signed-in person creates or rotates keys (403 `auth.api_key_cannot_create_keys`), confirming with password,
  TOTP, passkey or `reauth_token`; ≤ 100 keys per person, only permissions the creator holds.
- **Expiry mandatory**: default and maximum `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (365, range 1–3650).
- `allowed_ips` (≤ 50) → 403 `network_not_allowed` outside (REST and MCP). Fence to one unit (`org_id`) or to records
  (`records`, ≤ 100 `{kind, id, relation}`, stored as [shares](#sharing-a-record-with-an-expiry)); a records-only key
  sees only those records.
- `POST /api/v1/auth/api-keys/{id}/rotate`: the new key inherits everything; the old one lives `overlap_hours` more
  (default 24, max 72, `0` = stop now).
- Setting `auth.api_keys.require_approval`: new keys stay `pending` (401 `auth.api_key_pending`) until a person with
  `auth.api_keys.approve` calls `POST /all-api-keys/{id}/approve`; a key cannot approve.
- `kind` `human` (default) / `service` / `agent`. An `x-approval: agent` endpoint answers an agent key 202 with an
  approval request ([flow](guides/mcp.md#commands-that-wait-for-a-person)). One approval = one run, valid until 24 hours after the request,
  that credential only (409 `kernel.approval_invalid`), never reaching further than the agent did when it asked or than
  the approver does, both as they decided and now (403 `kernel.approval_too_narrow`: the approval is used up, ask again;
  what the agent itself lacks keeps its own error), and,
  where the endpoint takes `If-Match`, for that version of the record, or for "no record yet" with `If-None-Match: *`
  where it takes that (412 `kernel.approval_outdated`). The approver must still be able to approve when the agent
  resends (409 `kernel.approval_approver_revoked`, the approval expires). MCP
  tools marked so answer 403 `approval_required`: call REST; a tool marked `requires_approval_over_mcp` makes every MCP
  caller wait and asks by itself ([flow](guides/mcp.md#commands-that-wait-for-a-person)). Nobody approves through MCP (403
  `kernel.approval_outside_mcp`).

### AI agents and MCP

`tools/list` shows only tools you may call; the full check (step-up included) runs per call. `read_only` tools need
only `read`-risk permissions (checked for every tool by `crates/app/src/e2e/access.rs`). A read-only caller (support
grant of scope `read`, view-as) gets 403 `read_only_access` on other tools. Setup: [`guides/mcp.md`](guides/mcp.md).

### Step-up (re-confirm before sensitive actions)

Risk `destructive` or `money`, or a tenant-marked permission, needs a sign-in or `POST /api/v1/auth/me/reauth`
(`method` `password` / `totp` / `passkey` / `email_link`) within `AUTOXIDE_AUTH_STEP_UP_MINUTES` (default 15, 1–120);
else 401 `step_up_required` with `WWW-Authenticate: Bearer error="insufficient_user_authentication", …, max_age=<s>`
(RFC 9470); retry with the token `reauth` returns. Risk `sensitive_data` alone does **not** ask (mostly *seeing*
personal data, which OAuth clients — never recently authenticated — must still do).

Asked explicitly by the service (REST and MCP): approving an API key; deciding a module-raised approval (support
access, role activation); changing the support access mode; opening view-as; any agent command approval (the agent is
never asked); settings `auth.step_up`, `auth.step_up_permissions`, `auth.api_keys.require_approval`, provider
connections, `kernel.public_url`, `auth.link.*`, `auth.passkey_rp_id`; another user's first password
(`PUT /users/{id}/password`), turning off their MFA (`DELETE /users/{id}/mfa`), deleting their account
(`DELETE /users/{id}`, `DELETE /end-users/{id}`), enabling a disabled account (`PATCH /users/{id}`, `PATCH /end-users/{id}`); creating a webhook endpoint or changing its `url` / `events` (`webhooks.manage` is
`sensitive_data`); taking a copy of a tenant's data (starting an export, downloading it, making a download link); recording that you compared someone's identity documents.
API keys and OAuth clients cannot do any of these (403 `step_up_not_delegable`), except an agent's command a person approved. An automation rule never does these (403 `step_up_not_automatable`). Protect exports or reads by
adding their permissions to `auth.step_up_permissions`.

**Giving high-risk access** asks too (error names `auth.roles.grant`). High-risk role: `admin`, or holding a
`destructive`, `money`, `sensitive_data` or tenant-marked permission (wider than for use: an accomplice always passes
step-up in its own new session). Asked when a person gives such a role (`PUT /users/{id}/roles`,
`PUT /users/{id}/memberships`, also as eligible or changing its conditions / eligibility) or invites with it; adds or
widens such a permission in a role or lifts a ban on one (`PUT /roles/{id}`, even if nobody holds it: an OIDC
provider may point at it); drops `requires_mfa` of such a role; deletes or removes a role banning such a permission; sets
its activation rule; shares a record with a relation carrying such a permission; changes a per-unit setting a module
declares as loosening a control, or moves a unit while such settings exist. OIDC providers and platform support grants
need a `destructive` permission, so always ask; OIDC sign-ins then follow saved rules.

Tenant settings (`PUT /api/v1/kernel/settings/{name}`, `kernel.settings.manage` at the root): `auth.step_up` =
`true` (default) / `multi_factor` (needs `acr = mfa`, TOTP or passkey) / `false` (nobody is asked;
OAuth clients may then use the `destructive`, `money` and tenant-marked permissions, which they cannot while it is on
except in a command a person approved, but still none of the actions the service asks for explicitly, above); `auth.step_up_permissions` = extra permissions. **API keys
are never asked**: sensitive agent work goes through approval; keep `kernel.settings.manage` off keys. With
`auth.api_keys.require_approval` on, a key made by a holder of `auth.api_keys.approve` works at once only if their
session would pass step-up.

### Field-level access (personal data)

OpenAPI marks fields `x-data-class` (`personal`, `sensitive`, `financial`). Without `<module>.read_personal` the
**service** masks them (`a•••@example.com`, `090•••567`, `•••`), so REST and MCP agree; your own data is
never masked; filtering or sorting on such a field needs the permission. Among foundation modules only `auth` declares
`read_personal`; yours may, also per unit. Held but session too old for a tenant that requires step-up → 401
`step_up_required`, never a silently masked answer. A masked body has its own `ETag` (`"…-masked"`), valid in
`If-Match`. Reading `sensitive` fields writes `kernel.sensitive_data_read` (module, kind, ids, fields). Events with
personal data list a `personal_permission` in `GET /api/v1/kernel/modules`: a webhook endpoint subscribes only if its
creator holds it; the audit log and the webhook delivery history hide their payload from readers without it (`withheld`
in a delivery says why); they are never streamed.

### Sharing a record (with an expiry)

A shareable kind lets people share one record with a user, role, unit (or a key at creation). A share widens *which
records* a permission reaches, never adds a permission; deny still wins; you share only what you hold on
the record (403 `kernel.share_escalation`). Under `/api/v1/kernel`: `GET /shares/kinds`, `GET` / `POST /shares`,
`DELETE /shares/{id}` (MCP `list_share_kinds`, `list_shares`, `share_record`, `revoke_share`). `expires_at` must be
in the future; expired shares stop at once. Sharing with yourself, a role you hold or your unit is cut to your
activation's end and refused if some of your permissions have IP/hour conditions (403 `kernel.share_self_temporary`).
An activation that ends while you share, before the share is stored, refuses it (409 `kernel.share_access_ended`).
Events `kernel.share_granted`, `kernel.share_revoked`.

### Just-in-time roles and emergency accounts

- A role given as **eligible** (`eligible_role_ids`) grants nothing until activated. Rule: `PUT /roles/{id}/activation`
  (`auth.roles.manage`): `max_minutes` (1–1440), `requires_approval`.
- `POST /me/role-activations` `{role_id, org_id, reason (10–500 chars), minutes}` (session only, step-up) → 201
  `active`, or `pending` until another person with `auth.roles.manage` approves in `/kernel/approvals` (lapses after 24
  hours). Ends at `expires_at`; job `auth.role_activation_sweep` (every 5 minutes) records it;
  `DELETE /me/role-activations/{id}` ends early.
- **Emergency account**: `PUT /users/{id}/emergency` (`auth.users.manage` and the caller must hold every permission; session and step-up) marks a staff account holding
  `admin` at the root; each sign-in writes `auth.emergency_sign_in`, sent by `notifications` to every tenant admin.

### Conflicting permissions and the approvals inbox

Conflicting pairs a module declares do not block: saving a role granting both returns a `conflicts` warning (denies do
not count; `reason` follows `Accept-Language`).

**Approvals inbox** `/api/v1/kernel/approvals` (`GET`, `GET /{id}`, `POST /{id}/approve|reject`): only a signed-in
person decides (no key or agent). The decider holds each of the command's permissions the agent holds, at least as
widely (403 `kernel.approval_out_of_scope`): one grant covering each agent grant, or `unit` / `subtree` grants
together covering its branch; `subtree` at the root covers the tenant; an agent's `own` grant (its owner's records at
every unit) is covered only by the same person's `own` at that unit or reach over the whole tree. A permission the
agent holds at the root is decided by someone who holds it at the root, scoped or not: to let a branch decide, give the
agent the permission at that branch or bind its key to it (`org_id`). Whatever else
the command checks as it runs (what a role it gives holds, a second permission) is checked for what agent and approver
both hold, and the rules about one's own account count the approver too. Module-raised
requests (role activation, support access) need a person of the same tenant, entered directly, with step-up, not the
requester (403 `kernel.approval_self`), checked against the approver's permissions at decision time (that request's
membership conditions applied).

## 3. Platform staff entering a tenant's data

Tenants are equals: an account works in its own tenant only. The one way into another tenant is a **support grant** for
platform staff: `basis = support`, or `legal_request` for an authority's order. Mode per tenant (table
`auth_support_policy`):

| Mode | Meaning |
|---|---|
| `disabled` | `support` grants do not work (403 `auth.support_access_disabled`); `legal_request` does |
| `per_request` (**default**, also with no row) | staff request, a tenant person approves; direct grant → 409 `auth.support_request_required` |
| `standing` | `auth.support.grant` holders grant directly, ≤ `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` (default 8, 1–72) |

- **Mode**: `GET` / `PUT /api/v1/auth/support-access/mode` (`auth.support_access.read` / `.manage`); changing needs a
  tenant person signed in themselves (403 `auth.support_owner_only`), at the root, step-up; event
  `auth.support_access_mode_changed`. `disabled` revokes live `support` grants and cancels pending requests; a grant
  made before the latest change never returns.
- **Request**: `POST /api/v1/auth/support-requests` (`auth.support.request`, platform tenant only) `{tenant_id,
  role_id, scope, hours (1–4, fixed), reason (10–500), ticket_reference? (≤ 64)}`. The requester (also for direct
  grants) must hold every permission of the role at the platform root at least as widely as the role gives. Waits 24
  hours; `GET /support-requests[/{id}]`; `POST /support-requests/{id}/cancel` (requester only; 409
  `auth.support_request_closed`).
- **Approval**: kind `auth.support_access` in `/kernel/approvals`; `auth.support_access.approve` at the root, step-up.
  The grant gets the asked scope and hours; role permissions frozen at grant time.
- **Scope `read`**: only `read`-risk permissions; any method but `GET` / `HEAD` / `OPTIONS` (except a `POST` its module
  declares as only reading, `Routes::reads_only`) and any non-`read_only` MCP tool → 403 `read_only_access` before the
  handler.
- **`legal_request`**: `POST /api/v1/auth/support-grants` with required `legal_reference`, any mode; scope `read` when
  `withhold_notice = true` (grant, events and request log hidden from the tenant until
  `POST /support-grants/{id}/disclose`); the tenant cannot revoke it (403 `auth.support_grant_legal_request`).
- The tenant lists grants (`GET /api/v1/auth/support-access`) and revokes (`DELETE /support-access/{id}`,
  `auth.support_access.revoke`), effective next request. Each use logs the staff member's id, `actor_kind = support`.

### View as a user (read-only)

For debugging; **never acts for the user**. `POST /api/v1/auth/view-as` `{target_user_id, consent_code?}`
(`auth.view_as`, step-up, signed-in session) → 201 `{token, session_id, expires_at, target}`: a JWT (`sub` = viewed,
`act.sub` = viewer), no refresh token, ≤ **30 minutes**, re-checked against `auth_view_as_sessions` per request (401
`auth.view_as_session_ended`). End: `DELETE /api/v1/auth/view-as/current`.

| Viewed user | Condition |
|---|---|
| Staff of the same tenant | viewer covers all their permissions (403 `auth.target_has_more_permissions`); never a holder of `admin` at the root (403 `auth.view_as_owner`) |
| End user | their consent code (`POST /api/v1/auth/me/view-as-consent`: 6 digits, 30 minutes, single use, hashed, dead after 5 wrong tries; `DELETE /me/view-as-consent` withdraws it and ends open sessions; 403 `auth.view_as_consent_required` / `_invalid`) |
| Any, by platform staff | only inside a live `support` grant, not `legal_request` (403 `auth.view_as_legal_request`) |

Refused from an API key, another view-as session or a read-only grant (403 `auth.view_as_not_allowed`),
and for yourself (403 `auth.view_as_self`). Read-only at the kernel (REST and MCP, 403 `read_only_access`) except
ending the session. Events `auth.view_as_started`, `auth.view_as_ended`, `auth.view_as_consent_issued`.

## 4. For module authors

Walk-through: [`MODULE_GUIDE.md`](MODULE_GUIDE.md); example: `modules/notes` (`src/permissions.rs`, `src/service.rs`).

1. **Declare**: `ScopedPermission::new("notes.read", "…")` for data at a unit (see
   [Organization units](MODULE_GUIDE.md#organization-units)), `Permission::new` for the rest; listed in
   `Manifest::permissions` (a `ScopedPermission` with `.permission()`); optional
   `.conflicts([PermissionConflict::new(&A, &B, "why")])`.
2. **Endpoint**: `#[endpoint(…, permission = "notes.read")]` (`["a.x", "b.y"]` = any one; `signed_in`; `public`;
   `approval = "agent"`); missing = compile error. Handler takes `principal: Principal`; its doc names the permission.
3. **Service** (the real check, shared by REST and MCP): `principal.require(&P)?` for a plain `Permission`,
   `principal.may_attempt(&S)?` as the early check of a `ScopedPermission`; `require_at` /
   `require_write_at(db, &P, org)` for a unit; `scope_on(…)` for lists (same rules as per record, so lists match);
   `require_on(…)` for one record (with shares).
4. **MCP tool**: `.requires(P)`, plus `.read_only()` for reads; calls the same service.

- **Risk**: `Permission::with_risk(Risk::…)` (`read`, `write`, `destructive`, `sensitive_data`, `money`); default from
  the name (`….read` → `read`, else `write`). For a `sensitive_data` action handing out access call
  `principal.require_fresh(&P)?`.
- **Rules that are not permissions** ("the caller's own", "someone of this tenant", "not for yourself"): ask them of
  everyone behind an approved agent command, `principal.each_behind(|who| …)?` (the caller alone otherwise); a rule about
  one account wraps its error in `principal.refusal_about(user_id, error)`. Permissions are already narrowed to both, and
  `require_on` / `scope_on` ask both.
- **Your own rules about how much the caller holds** ("you cannot give more than you have"): `principal.ask(|who| …)?`, or
  `unstable::access::who_lacks` with `principal.alone()` when the rule reads the database. When an approved agent command is
  refused, the answer then says whether the agent or the approval falls short. `require*` / `scope*` already do.
- **Field classes**: `#[schema(extensions(("x-data-class" = json!("personal"))))]`; mask in the service (never the
  handler) unless `principal.sees_personal(&READ_PERSONAL)?` (`sees_personal_at` per unit), with
  `autoxide_kernel::privacy` (`mask_email`, `mask_phone`, `mask_url`, `mask_text`; `SensitiveReads::record` for the
  event); wrap a masked `Tagged` in `version::Masked`. Personal-data events: `EventInfo::personal(READ_PERSONAL)`.
- **Shares**: `ShareKind::new("notes.note", NOTES_WRITE.permission(), &[ShareRelation::new("viewer",
  &[NOTES_READ.permission()]), …])`, registered with `StartContext::shareable(kind, target)`; `ShareTarget` reads with
  `read_latest()`; override `ShareTarget::targets` with one query (the offline sync feed asks for a page of records
  at once; the default asks `target` per record). Lists of a shareable kind use `scope_on`, which opens the records shared with a records-only key. `.guarded_by(PERMISSION)` on the kind: a caller who does not own the
  record needs that permission to share it or choose it for a records-only key (`kernel.share_guard_missing`, 403) —
  for kinds whose readers see a masked view unless they hold `<module>.read_personal`. The owner always may.

## 5. Error codes

All in [`error-codes.md`](error-codes.md) (English and Vietnamese); each is named above where its rule is.

## 6. Known limits

- Not available: role simulation, a "who can access this record" query, an unused-permission report, periodic access
  reviews, OpenID AuthZEN, `on_behalf_of` for agents, a permission-decision cache, the metric `access_denied_total`.
  `POST /api/v1/me/can` explains only `missing_permission`, module off, read-only and quota.
- View-as: no `Autoxide-View-As` response header, `secret` fields are not dropped, the viewed user is not notified.
- Request-log rows are not tied to a support grant or view-as session; there is no
  `GET /support-access/{id}/requests`.
- No `read_financial` permission (no module declares one).
- Conditional-membership IP / hour checks do not apply to jobs.
- Deleting a unit does not remove shares to it.
