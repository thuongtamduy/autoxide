# Syncing staff from your identity provider (SCIM 2.0)

Vietnamese: [`scim.vi.md`](scim.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`). They run as tests against every build, so they match the server of this version.

A company that keeps its people in Microsoft Entra ID, Okta or Google Workspace can let that system manage their Autoxide accounts over [SCIM 2.0](https://www.rfc-editor.org/rfc/rfc7644): someone added there gets a staff account here; someone who leaves is disabled at once — their sessions, refresh tokens and API keys are revoked in the same step, with no one having to remember.

The SCIM endpoint is `/api/v1/auth/scim/v2` (`Users`, `Groups`, `ServiceProviderConfig`, `ResourceTypes`, `Schemas`). It follows the SCIM standard, not the usual Autoxide conventions: bodies are `application/scim+json`, lists are `ListResponse` with `startIndex` / `count`, and errors use the SCIM error schema (`status`, `scimType`, `detail`).

## 1. Create a SCIM token

Needs the permission `auth.scim.manage`, a plan with the feature `auth.scim`, and a signed-in session: an API key cannot create one (`auth.session_required`). The token belongs to the tenant, works only on the SCIM endpoint, and is shown once.

**A token can do only what the person who created it can do now.** It can create accounts, but it gives, takes away, disables or deletes only within that person's current permissions: an account with permissions they lack cannot be disabled or deleted with it, and a group's role they could not give themselves cannot be given or taken away through it (`403`). Create the token from an account that holds every role your group mappings give — usually an administrator.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

<!-- example: create-token -->
```bash
curl -sS "$API/api/v1/auth/scim/tokens" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Microsoft Entra ID"}'
# expect: 201
# save: SCIM=.data.token_secret
```

The response also has `scim_base_path` (`/api/v1/auth/scim/v2`): put your server's public address in front of it for the provider. List tokens with `GET /api/v1/auth/scim/tokens` (never with their secret). To rotate, create a new token, switch the provider to it, then `DELETE /api/v1/auth/scim/tokens/{id}` the old one. A tenant has at most 5.

**Rotate the token when its creator leaves or loses roles.** Otherwise removing people from mapped groups and disabling leavers fails quietly in the provider (it receives `403`). `GET /api/v1/auth/scim/tokens` shows `creator_status` for each token: `disabled`, `deleted` or `missing_permission` (no longer holds `auth.scim.manage`) means rotate now. A creator who was only demoted shows `active` but the token is limited to their new roles: rotate then too.

## 2. Set up the provider

- **Microsoft Entra ID** — *Enterprise applications → New application → Create your own application* (not in the gallery). Under *Provisioning*, choose *Automatic*; *Tenant URL* `https://api.example.com/api/v1/auth/scim/v2`, *Secret Token* the SCIM token; *Test Connection*. In *Mappings*, keep `userName` ← `userPrincipalName`, map `emails[type eq "work"].value` ← `mail`, and prefer `externalId` ← `objectId`. Entra disables people with `PATCH active=false` and deletes them later.
- **Okta** — open the app integration, *General → Provisioning: SCIM*. In *Provisioning → Integration*: *SCIM connector base URL* as above, *Unique identifier field for users* `userName`, actions *Push New Users*, *Push Profile Updates* and *Push Groups*, *Authentication Mode* *HTTP Header* with the SCIM token. Under *To App*, turn on *Create Users*, *Update User Attributes* and *Deactivate Users*.
- **Google Workspace** — automatic provisioning only reaches apps in Google's catalog. Until Autoxide is listed there, use a SCIM bridge that reads Google Workspace, or let staff sign in with Google ([`oidc.md`](oidc.md)) and give new accounts a role there.

Check what the server supports (no token needed):

<!-- example: service-provider-config -->
```bash
curl -sS "$API/api/v1/auth/scim/v2/ServiceProviderConfig"
```

## 3. What each call does

| Provider call | In Autoxide |
| --- | --- |
| `GET /Users?filter=userName eq "…"` | Finds the linked account (`userName` without case; `externalId` with case). |
| `POST /Users` | Creates a staff account without a password — the person signs in with your sign-in provider or sets a password by reset. An existing staff account with the same email, not yet linked, is taken over instead of duplicated. |
| `PUT` / `PATCH /Users/{id}` | Changes `userName`, `externalId`, the name and the work email (treated as verified). Never the password or two-step sign-in. Any change to an account with permissions the token's creator lacks is refused (`403`) — so a provider using a token created by someone who is not an administrator gets `403` whenever it changes anything about an administrator. Changing the email of a linked account also signs it out everywhere and removes its password, passkeys, two-step sign-in and API keys: the person signs in through your provider or resets the password at the new address. SCIM tokens the account created are revoked too. Run machine-to-machine integrations with an API key of a separate service account whose email your provider does not manage, or they stop when the provider changes a person's email (for example a new email domain). The same goes for the SCIM token itself: create it from a separate staff account whose email the provider does not manage, or changing (or disabling) its creator revokes the very token the provider is using and syncing stops with `401`. |
| `active: false` | Disables the account and, in the same transaction, revokes every session, refresh token and API key. Turning it back on does not bring the API keys back. The last active administrator cannot be disabled (409). |
| `DELETE /Users/{id}` | Deletes the account like any account deletion; other modules delete what they keep about the person. |

Example calls, as a provider makes them:

<!-- example: create-user -->
```bash
curl -sS "$API/api/v1/auth/scim/v2/Users" -H "Authorization: Bearer $SCIM" -H "Idempotency-Key: $(uuidgen)" \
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

Every change is in the audit log with the actor kind `scim`.

## 4. Groups and roles

The provider can also push its groups (`/Groups`; Okta: *Push Groups*, Entra ID: assign groups to the app). A group gives nothing by itself: the tenant decides what it means with **mapping rules** — "members of group X hold role R at unit N".

1. Let the provider push the group, then find its id with `GET /api/v1/auth/scim/groups` (member count, rule count). Groups without a rule also show up in the work inbox (`auth.scim_unmapped_groups`).
2. Add a rule with `POST /api/v1/auth/scim/group-mappings` and `{"group_id": "…", "org_id": "…", "role_id": "…"}` (`org_id` is the tenant id for the root unit). You must be able to give that role at that unit yourself. Current members get the role at once if the SCIM token that added them to the group could give it too; the response lists who holds it now in `granted_user_ids`, who could not be given it (for example the plan's staff limit is reached) in `failed` with an error code — they get it on the next successful sync — and who **waits for approval** in `waiting_user_ids`. While a group has no rules, anyone holding a SCIM token can add people to it; a rule you add later does not raise the people a low-rights token added. Approve each waiting member you vouch for with `POST /api/v1/auth/scim/groups/{group_id}/members/{user_id}/approve` (you must be able to give every role the group's rules give). Members added before this check existed count as waiting too.
3. From then on, people added to or removed from the group gain or lose the role at once — if the SCIM token's creator can give that role; otherwise the change is refused (`403`) and nothing is written. A role someone was given by hand is never removed by SCIM, and a role two groups give stays while the person is in either. Every account has a **voucher**: the person whose SCIM token created it, or last changed its email through SCIM, or approved it. An existing account that SCIM claims by its email has no voucher, since its old password and sessions are still there: new roles from SCIM wait for approval. A group's rules give a role only if both the token that added the person to the group and the account's voucher can give it; otherwise the person waits for approval. So a low-rights token cannot create an account with its own email and password and have an administrator's token raise it later — that account waits. Approving it (`POST /api/v1/auth/scim/groups/{group_id}/members/{user_id}/approve`) makes you its voucher when the old one cannot give the group's roles, and then every old way into the account is revoked first — password, sessions, API keys, passkeys, two-factor setup, sign-in links: send the account's email as you saw it in the body (`{"email": "…"}`): you vouch for that email, and the approval is refused with `409` (`auth.scim_member_email_changed`) if it changed since. Becoming the voucher counts for all the account's groups: even approving it in a group with a low role lets other rules give it any role you could give. An identity provider that sends the account's email with an administrator's token makes that token's creator the voucher at once (the email change revokes the old ways in). **After upgrading:** accounts linked before this check existed have no known voucher, so roles SCIM would give them from now on wait for approval (roles they already hold stay). If the account's email or link changes while the sync runs, the sync starts over; if it keeps changing the provider gets `409` (`auth.scim_link_changed`) and sends the request again.

Remove a rule with `DELETE /api/v1/auth/scim/group-mappings/{id}` (you must be able to give its role yourself, `auth.role_beyond_you` otherwise); deleting the group in the provider removes its rules and the roles it gave.

## 5. What is supported

- Filters: `eq`, `ne`, `co`, `sw`, `ew`, `pr`, joined with `and` / `or` and parentheses. Users by `userName`, `externalId`, `emails`, `active`, `id`. Anything else answers `400` with `scimType` `invalidFilter`.
- `PATCH` (RFC 7644 §3.5.2): `add`, `replace`, `remove`, with paths such as `active`, `name.givenName`, `emails[type eq "work"].value`, or without a path. Attributes Autoxide does not keep (enterprise extension, phone numbers, title…) are ignored.
- Paging: `startIndex` (from 1) and `count` (at most 200).
- Not supported: bulk, sorting, ETags, password change.

Errors: `401` without a valid SCIM token, `403` when the plan lacks `auth.scim` or the change goes beyond the token creator's permissions (no `scimType`), `404` for an id of another tenant, `409` `uniqueness` when `userName`, `externalId` or the email belongs to another account, `400` `invalidValue` / `invalidSyntax` / `invalidPath` / `noTarget` / `mutability` for a wrong body.

## Personal data

The tenant is the controller of its staff data and Autoxide processes it on the tenant's instructions (Vietnam's Personal Data Protection Law 91/2025/QH15 — check the original text with a legal expert). Only the attributes listed above are stored; the SCIM link is exported with the account and deleted with it.
