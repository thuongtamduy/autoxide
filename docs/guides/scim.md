# Syncing staff from your identity provider (SCIM 2.0)

Read when: Microsoft Entra ID, Okta or Google Workspace should create, change and disable staff accounts.

- Endpoint `/api/v1/auth/scim/v2` (`Users`, `Groups`, `ServiceProviderConfig`, `ResourceTypes`, `Schemas`), per
  [RFC 7644](https://www.rfc-editor.org/rfc/rfc7644) — not Autoxide conventions: `application/scim+json`,
  `ListResponse` with `startIndex` / `count`, SCIM errors (`status`, `scimType`, `detail`).
- Someone who leaves is disabled at once; sessions, refresh tokens and API keys are revoked in the same step.
- Every change is in the audit log with actor kind `scim`.

## 1. Create a SCIM token

Needs `auth.scim.manage`, the plan feature `auth.scim`, and a signed-in session (API key: `auth.session_required`).
The token belongs to the tenant, works only on the SCIM endpoint, and is shown once. At most 5 per tenant.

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

<!-- example: create-token -->
```bash
curl -sS "$API/api/v1/auth/scim/tokens" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Microsoft Entra ID"}'
# expect: 201
# save: SCIM=.data.token_secret
```

- Give the provider your public address + `scim_base_path` from the answer.
- **The token can do only what its creator can do now**, within the parent tenant's guardrails
  ([`ACCESS.md`](../ACCESS.md#guardrails-parent-tenant-limits-like-an-aws-scp)). It creates accounts, but changes,
  disables, deletes, gives or takes roles only within the creator's current permissions (else `403`, which the
  provider swallows quietly). Only a staff account of the tenant itself creates one: entered through a delegation or
  support access, `403 auth.home_account_required`.
  Create it from an account that holds every role your group mappings give, and whose email the provider does **not**
  manage: changing or disabling the creator through SCIM revokes the token (sync stops with `401`).
- `GET /api/v1/auth/scim/tokens` shows `creator_status`: `disabled`, `deleted`, `missing_permission` ⇒ rotate now;
  rotate also when the creator was demoted (still `active`). Rotate: create new, switch the provider,
  `DELETE /api/v1/auth/scim/tokens/{id}` the old one.
- Before a token expires, the event `auth.scim_token_expiring` is recorded once: 14 days ahead, or halfway through the
  life of a token that lives less than 28 days.
- Ending a person's sessions (`DELETE /api/v1/auth/users/{id}/sessions`) keeps the SCIM tokens they created, like
  their API keys; disabling or deleting the account, or a password reset, revokes them.

## 2. Set up the provider

- **Entra ID** — Enterprise applications → New application → Create your own (non-gallery). Provisioning:
  Automatic, *Tenant URL* `https://api.example.com/api/v1/auth/scim/v2`, *Secret Token*. Mappings: keep `userName` ←
  `userPrincipalName`, `emails[type eq "work"].value` ← `mail`, prefer `externalId` ← `objectId`. Entra disables with
  `PATCH active=false`, deletes later.
- **Okta** — app integration → General → Provisioning: SCIM. Integration: base URL as above, unique identifier
  `userName`, actions Push New Users / Push Profile Updates / Push Groups, auth mode HTTP Header with the token. To
  App: Create Users, Update User Attributes, Deactivate Users.
- **Google Workspace** — auto-provisioning only reaches catalog apps: use a SCIM bridge, or [Google sign-in](oidc.md)
  with a default role.

<!-- example: service-provider-config -->
```bash
curl -sS "$API/api/v1/auth/scim/v2/ServiceProviderConfig"
```

## 3. What each call does

| Provider call | In Autoxide |
| --- | --- |
| `GET /Users?filter=userName eq "…"` | Finds the linked account (`userName` case-insensitive, `externalId` case-sensitive) |
| `POST /Users` | Creates a staff account without password; an unlinked staff account with the same email is taken over, not duplicated |
| `PUT` / `PATCH /Users/{id}` | Changes `userName`, `externalId`, name, work email (treated as verified); never password or two-step. Changing a linked account's email signs it out everywhere and removes password, passkeys, two-step, API keys and SCIM tokens it created — so run integrations with a service account whose email the provider does not manage |
| `active: false` | Disables and, in one transaction, revokes sessions, refresh tokens, API keys (not restored on re-enable). The last active administrator: `409` |
| `DELETE /Users/{id}` | Deletes the account like any account deletion |

<!-- example: create-user -->
```bash
curl -sS "$API/api/v1/auth/scim/v2/Users" -H "Authorization: Bearer $SCIM" \
  --json '{"schemas":["urn:ietf:params:scim:schemas:core:2.0:User"],"userName":"grace@example.com","externalId":"8f2c1e","name":{"givenName":"Grace","familyName":"Hopper"},"emails":[{"value":"grace@example.com","type":"work","primary":true}],"active":true}'
# expect: 201
# save: USER=.id
```

<!-- example: find-user -->
```bash
curl -sS "$API/api/v1/auth/scim/v2/Users?filter=userName%20eq%20%22Grace%40example.com%22" -H "Authorization: Bearer $SCIM"
```

<!-- example: disable-user -->
```bash
curl -sS -X PATCH "$API/api/v1/auth/scim/v2/Users/$USER" -H "Authorization: Bearer $SCIM" \
  --json '{"schemas":["urn:ietf:params:scim:api:messages:2.0:PatchOp"],"Operations":[{"op":"replace","path":"active","value":false}]}'
```

## 4. Groups and roles

A pushed group gives nothing until a **mapping rule** says "members of group X hold role R at unit N".

1. Find the group: `GET /api/v1/auth/scim/groups` (unmapped groups also appear in the work inbox,
   `auth.scim_unmapped_groups`).
2. `POST /api/v1/auth/scim/group-mappings` `{"group_id", "org_id", "role_id"}` (`org_id` = tenant id for the root).
   You must be able to give that role there, and the unit must be active (`403 org_frozen`; if it is deactivated later,
   syncing gives no new roles there and keeps those already given). The answer splits current members into `granted_user_ids`, `failed`
   (with a code, e.g. staff limit; retried on the next sync) and `waiting_user_ids` (need approval).
3. Afterwards, joining / leaving the group gives / takes the role at once — if the token's creator can give it, else
   `403` and nothing is written. Roles given by hand are never removed by SCIM; a role two groups give stays while
   either applies.
4. `DELETE /api/v1/auth/scim/group-mappings/{id}` removes a rule (`auth.role_beyond_you` if you cannot give its
   role); deleting the group in the provider removes its rules and the roles they gave.

**Approval (anti-escalation).** A rule gives a role only if both the token that added the person to the group and the
account's **voucher** can give it; otherwise the person waits.

- Voucher = whoever's token created the account, last changed its email through SCIM, or approved it. An existing
  account claimed by email has none (its old password and sessions remain), nor do accounts linked before this check
  existed; members added while a group had no rule also wait.
- Approve: `POST /api/v1/auth/scim/groups/{group_id}/members/{user_id}/approve` with `{"email"}` as you saw it (you
  must be able to give every role the group's rules give). If you become the voucher, every old way in is revoked
  first (password, sessions, API keys, passkeys, two-step setup, sign-in links); a changed email answers
  `409 auth.scim_member_email_changed`. Being voucher counts for all the account's groups.
- An email sent with an administrator's token makes that token's creator the voucher at once.
- Email, link, groups or roles changing mid-sync: the sync restarts; persistently
  `409 auth.scim_link_changed`, and the provider retries.

## 5. Supported

- Filters `eq ne co sw ew pr`, `and` / `or`, parentheses; Users by `userName`, `externalId`, `emails`, `active`, `id`
  (else `400 invalidFilter`).
- `PATCH` `add` / `replace` / `remove`, with or without path (`active`, `name.givenName`,
  `emails[type eq "work"].value`); unknown attributes are ignored. Per request: ≤ 1000 operations, ≤ 1000 `members`
  and ≤ 100 `emails` (summed over operations; a filtered path or a single entry counts one), ≤ 100 entries in a list
  value of any other attribute. A group holds ≤ 10 000 members, a user ≤ 100 `emails`. Each operation walks its list
  once; the work of a request (entries walked, times filter clauses, weighted by string length) and the bytes a
  sub-attribute or filtered write copies into entries are capped, so put many member changes into a few operations
  with simple filters. Beyond: `400 invalidValue`.
- Paging `startIndex` (from 1), `count` ≤ 200. Not supported: bulk, sorting, ETags, password change.
- Errors: `401` bad token; `403` plan lacks `auth.scim` or beyond the creator's permissions; `404` other tenant's id;
  `409 uniqueness`; `400` `invalidValue` / `invalidSyntax` / `invalidPath` / `noTarget` / `mutability`.

Personal data: the tenant is the controller, Autoxide the processor (Law 91/2025/QH15). Only the attributes above are
stored; the SCIM link is exported and deleted with the account.
