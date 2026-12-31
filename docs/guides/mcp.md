# Connecting an AI agent over MCP

Read when: connecting an AI agent or MCP client (Claude, ChatGPT, Cursor, an IDE, your own) to Autoxide.

[Model Context Protocol](https://modelcontextprotocol.io) at `/mcp` (Streamable HTTP). Each tool runs the same code as its REST endpoint with the same permission. Two ways to authenticate: an **API key** (every client) or **OAuth sign-in** (clients that support MCP authorization; no key to copy).

## With an API key

Give the agent its own key with only what its job needs (here: read the organization tree and roles).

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

<!-- example: create-agent-key -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Reading agent","permissions":["organizations.units.read","auth.roles.read"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: AUTOXIDE_AGENT_KEY=.data.key
```

<!-- example: agent-sees-its-permissions -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

### Client configuration

- Claude Code: `claude mcp add --transport http autoxide https://api.example.com/mcp --header "Authorization: Bearer $AUTOXIDE_AGENT_KEY"`
- Clients that take a Streamable HTTP server with headers (Cursor: `~/.cursor/mcp.json`; do not commit the key):

  ```json
  {"mcpServers": {"autoxide": {"url": "https://api.example.com/mcp",
    "headers": {"Authorization": "Bearer ${env:AUTOXIDE_AGENT_KEY}"}}}}
  ```

- Clients that only run local (stdio) servers (Claude Desktop, `claude_desktop_config.json`): bridge with [`mcp-remote`](https://www.npmjs.com/package/mcp-remote) (Node.js; plain HTTP only to `localhost`):

  ```json
  {"mcpServers": {"autoxide": {"command": "npx",
    "args": ["-y", "mcp-remote", "http://127.0.0.1:8080/mcp", "--header", "Authorization:${AUTOXIDE_AUTH}"],
    "env": {"AUTOXIDE_AUTH": "Bearer axk1_…"}}}}
  ```

- Plain `curl` (JSON-RPC): send `Accept: application/json, text/event-stream`, or the answer is `406 not_acceptable`.
- `/mcp/<module>` (e.g. `/mcp/organizations`) serves one module's tools, resources and prompts only, with the same authentication: fewer tool descriptions for the model.

## Calling MCP with curl

The same calls any client makes, against `autoxide demo` (`$API` is e.g. `http://127.0.0.1:8080`; `$TOKEN` from the sign-in above, or an agent key). JSON-RPC over HTTP POST; `Accept` must list both types.

```sh
# 1. initialize: protocol version, capabilities, instructions
curl -sS "$API/mcp" -H "Authorization: Bearer $TOKEN" -H "Accept: application/json, text/event-stream" \
  --json '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'

# 2. tools/list: only the tools this credential may call
curl -sS "$API/mcp" -H "Authorization: Bearer $TOKEN" -H "Accept: application/json, text/event-stream" \
  --json '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'

# 3. tools/call: a write with an Idempotency-Key; sending it again answers the same result with `idempotent-replayed: true`
KEY=$(uuidgen)
curl -sS -i "$API/mcp" -H "Authorization: Bearer $TOKEN" -H "Accept: application/json, text/event-stream" \
  -H "Idempotency-Key: $KEY" \
  --json '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"organizations.create_unit_type","arguments":{"code":"branch","name":"Branch"}}}'
```

The result is `{"result":{"content":[{"type":"text","text":"{\"data\":…}"}],…}}`; a failed call has `"isError":true` and the REST `code` in the text. Resend step 3 with the identical body (same `id`) and key to retry safely.

## With OAuth sign-in

On when both are set: `AUTOXIDE_HTTP_PUBLIC_URL` (the issuer, e.g. `https://api.example.com`, **no path** — with a path OAuth stays off and the log says why) and `AUTOXIDE_AUTH_OAUTH_CONSENT_URL` (your interface's consent page, with `{token}`, e.g. `https://app.example.com/connect?request={token}`). Other settings: `AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION` (RFC 7591, **off** by default: clients register with a client metadata document; turn it on only for clients that cannot), `AUTOXIDE_AUTH_OAUTH_GRANT_DAYS` (longest approval, 1–365), `AUTOXIDE_AUTH_OAUTH_ALLOW_PRIVATE_NETWORKS` (**tests only**: lets anyone make the server fetch internal addresses). `autoxide doctor` (check `auth.mcp_oauth`) says whether it is on: `ok` either way, with the issuer when on, and a hint naming the two settings when off.

Standards: [MCP authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) 2026-07-28 — OAuth 2.1 + PKCE `S256`, RFC 9728 (`/.well-known/oauth-protected-resource/mcp`), RFC 8414 (`/.well-known/oauth-authorization-server`), RFC 8707, client metadata documents, RFC 7591 (`/api/v1/auth/oauth/register`), RFC 7009 (`/revoke`), RFC 8693 (token exchange). Off: the well-known documents answer `404 oauth_unavailable`, API endpoints `auth.oauth_disabled`.

Connecting a client: give it `https://api.example.com/mcp` (or `/mcp/<module>`). Claude and ChatGPT (web) connect from the internet: the address must be public `https://`. Claude Code: `claude mcp add --transport http autoxide https://api.example.com/mcp`, then `/mcp` → authenticate. Loopback redirects accept any port for `127.0.0.1` / `[::1]`, not for `localhost` (RFC 8252).

Flow: `/mcp` without a token → `401` with `WWW-Authenticate: Bearer resource_metadata=…` → client identifies (metadata document URL as `client_id`, or `/register`) → browser to `/api/v1/auth/oauth/authorize` (parameter errors answer `400` there, never redirect) → your consent page → code → `/token` → `Authorization: Bearer axo1_…`.

### Tokens and scope

- Access `axo1_…` is short-lived; refresh `axr1_…` works once. Refresh **one at a time**: a reused refresh token is treated as theft and revokes the approval.
- A token for `/mcp` also works on `/mcp/<module>`. REST `/api/v1` is a separate resource (`resource=https://api.example.com/api/v1`).
- The client acts as the person (kind `agent`), never beyond the approved permissions **and** what the person can do now.
- Calling something not approved: `403` with `WWW-Authenticate: Bearer error="insufficient_scope", scope="…"`; reconnect and approve it.
- Only staff accounts approve (`403 auth.oauth_staff_only`); the approval belongs to the tenant signed in on the consent page.

### The consent page (your interface)

Needs the person's own signed-in session; an API key or OAuth token gets `403 auth.session_required`, so a client cannot approve itself.

1. Read `request` from the address (sign in first if needed; requests wait 10 minutes, then `404 auth.oauth_request_not_found`).
2. `GET /api/v1/auth/oauth/requests/{token}`. Show `client_host` and `redirect_host` prominently; `client_name` is unverified, never show it alone. `registration` `dynamic` means anyone could have chosen the name. Warn when `localhost_redirect` is `true` (any program on the device could pose as the client). Pre-select `permissions` with `requested: true`; a prefix such as `organizations.*` is stored as the exact names chosen.
3. `POST …/requests/{token}/approve` (`permissions`, optional `days` ≤ `AUTOXIDE_AUTH_OAUTH_GRANT_DAYS`) or `…/deny`; a permission not offered or `days` out of range answers `422`. A permission whose `risk` is `destructive`, `sensitive_data` or `money` needs `reauth_token` (`POST /api/v1/auth/me/reauth`), else `422`. A sign-in older than `AUTOXIDE_AUTH_STEP_UP_MINUTES` answers `401 step_up_required`: reauth, retry with the returned `access_token`. The request keeps waiting after either.
4. Set `window.location` to the answer's `redirect_to`.

### Token exchange (narrower token for a sub-agent)

`POST /api/v1/auth/oauth/token` with `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, `subject_token=axo1_…`, `subject_token_type=urn:ietf:params:oauth:token-type:access_token`, `client_id`, `scope` (required, a subset) and `actor_name`. No refresh token; cannot be exchanged again; a separate approval linked by `parent_grant_id`, revocable alone, revoked with its parent; at most 20 alive per approval.

### Revoking

- The person: `GET` / `DELETE /api/v1/auth/me/oauth-grants[/{id}]`. Administrators: `GET /api/v1/auth/oauth-grants` with `auth.oauth_grants.read` or `auth.oauth_grants.manage`, `DELETE /api/v1/auth/oauth-grants/{id}` with `auth.oauth_grants.manage` (MCP: `auth.list_oauth_grants`, `auth.revoke_oauth_grant`). Both need a signed-in session in the person's own tenant. The client: `POST /api/v1/auth/oauth/revoke`.
- Automatic: locking, disabling or deleting the account, account recovery, a password change that ends other sessions, "sign out everywhere". Automation rules created through a client pause.
- Audit events `auth.oauth_granted`, `auth.oauth_revoked`; `auth.oauth_refresh_token_reused` when a used refresh token is sent again (the approval is revoked and the person who approved it gets a mail). Every change through a client records which client acted for whom.

### OAuth problems

| Symptom | Fix |
|---|---|
| `400 auth.oauth_client_invalid` | Metadata document unreachable or invalid (`https`, port 443, public, ≤ 5 KB, `client_id` = its URL, no secret), or dynamic registration is off. |
| `400 auth.oauth_redirect_invalid` | `redirect_uri` not registered. |
| `400 auth.oauth_request_invalid` | `code_challenge_method` must be `S256`; `resource` must be `…/mcp`, `…/mcp/<module>` or `…/api/v1`. |
| `/token` answers `invalid_grant` | Approval expired or revoked, person can no longer sign in, or two refreshes at once. Reconnect. |
| `auth.oauth_rate_limited` | Too many authorization requests from one address; wait a minute. |

## What the agent can do

- Tools: [`docs/mcp-tools.json`](../mcp-tools.json) (input schemas, permission, kind) or `/llms-full.txt` on the server. `tools/list` shows only what the credential allows; a hidden tool answers `Unknown tool`, like one that does not exist. Tools that need a password session are hidden from API keys and OAuth tokens: `auth.create_api_key`, `auth.rotate_api_key`, `auth.activate_role`, `auth.end_my_role_activation`, `auth.mark_emergency_account`, `auth.unmark_emergency_account`, `auth.revoke_oauth_grant`, `auth.resend_email_verification`, `kernel.decide_approval`, `kernel.export_tenant`. Tools that send mail (`auth.create_invitation`, `auth.resend_invitation`, `auth.resend_user_email_verification`, `auth.resend_email_verification`) take `language` (`en`, `vi` or an `Accept-Language` value); without it the mail uses the caller's account language, else English. REST reads `Accept-Language` instead and, without it, sends English.
- Results have the REST shape (`{"data": …}` or a page with `pagination`); errors carry the REST `code`. Deprecated tools say so in their description and in `_meta.autoxide/deprecation`.
- A tool that changes a record takes `version`: send the record's `version` as returned (quoted or not), or its `updated_at` where it has no `version`; a stale one answers `precondition_failed` with `current` (the record as it is now, as in the REST `412`) and its `version`: merge your change and retry with that `version`.
- An unknown filter value (e.g. `audit.list_entries` `module`) is an error listing accepted values, not an empty list.
- Every write is audited with `actor_api_key_id`; API-key calls share the key's rate limit.
- Retrying a write: a tool with a `reference` input writes once per reference (same content → first result, different → `reference_reused`; use a business id, not a random one). Any other write: HTTP header `Idempotency-Key` on `tools/call`, resending the identical body **including the JSON-RPC `id`**; a different call with the same key → tool error `idempotency_key_reused`.
- Text from records is marked untrusted: [untrusted-content.md](untrusted-content.md).

### Commands that wait for a person

Approval is declared per endpoint, not by HTTP method: a command waits when its OpenAPI operation carries `x-approval: "agent"` (and its tool has `requires_approval_for_agent` in `annotations`). Most deletes, money movements and irreversible or privilege-granting commands carry it (replacing a role, moving or erasing a tenant); a few `DELETE`s do not — revoking a credential or session, or removing the caller's own small data — so check the operation, not the verb. When an agent (API key of kind `agent`, or an OAuth client) calls such a command, REST answers `202` with an approval request and the tool answers the error `approval_required` (it creates no request: call the REST endpoint to ask). A person who holds every permission of the command that the agent holds, at least as widely (for a permission-free command: the agent's owner), in their own session, calls `POST /api/v1/kernel/approvals/{id}/approve` or `/reject`. Sending the identical command again while it waits answers `202` with the same request (never a second one). After approval the agent resends the identical request with the same `Idempotency-Key` and `Autoxide-Approval: <id>`. The request is valid for 24 hours from when the agent asked, waiting and running included: approving it does not extend that, and after it the request reads `expired`; ask again. An agent never approves its own requests. A command that is risky only for some inputs lists the ones that run at once in `x-approval-unless` (and `approval_unless` in the tool's `annotations`): recording a consent waits, recording a withdrawal (`{"granted": false}`) does not.

**Tools whose every MCP call waits.** A tool with `requires_approval_over_mcp` in `annotations` (its description says "Every call waits for a person's approval") waits whoever is signed in: an agent, but also a person's own session, a service account or an app, because a program sends the call. Such a tool asks by itself, without REST:

1. The first call does nothing, records the request and answers the error `kernel.approval_pending`, with `approval`: `id`, `status`, `expires_at`, `url`. Calling again while it waits answers the same request. Arguments the tool cannot read, or that are not valid, get the tool's own error at once and record nothing.
2. A person approves it outside MCP, in the app (`POST /api/v1/kernel/approvals/{id}/approve`): anyone who may approve a command, the person whose session sent the call included. They confirm it is them (step-up), also on behalf of an app or key that can never confirm; a person's own session still confirms for a sensitive permission, when it asks and when it runs the approved call (`step_up_required`: reauth, call again; the approval stays usable, unless the tool asks for the confirmation only as it runs: then ask again). A call that needs no permission is approved only by the person who made it: from a service account it answers `kernel.approval_no_decider`. `kernel.get_approval` tells the outcome.
3. The same call again, with exactly the same arguments (key order does not matter) and the same credential (the same API key or app; for a person, any of their sessions), runs once. Nothing names the approval: the server finds it. One call more asks for a new approval; `approval.previous` then tells how the last identical request ended (`used`: the command may already have run, check first; `rejected`, with its `reason`). Of two identical calls at the same moment one runs, the other answers `kernel.approval_just_used` or asks again; one approval never runs the command twice. `tasks/cancel` answers the error of the approval step when its tool was not run.

Everything below applies to it too: 24 hours, at most one run, the permissions checked again as it runs. A tool that takes `version` needs it in every call (`kernel.approval_version_required`); a record changed meanwhile answers `kernel.approval_outdated`. An approval given over MCP never opens a REST command, nor the other way round.

**While the tenant is read-only**, a request can be approved only when its endpoint or tool works in that state (closing a request about personal data, erasing a person's data, deleting an account…); approving any other answers `403 tenant_read_only`, changes nothing, and the request keeps waiting: approve it once the tenant can be written again, before it expires. Rejecting always works. If such a command was approved before the tenant became read-only, sending it again answers `tenant_read_only` and the approval stays usable. An endpoint that works only in part then (it takes a withdrawal of consent, not a consent) can be approved, but the part it refuses answers `tenant_read_only` as it runs and uses the approval up.

**Nobody approves through MCP.** `kernel.decide_approval` only rejects; `approve` answers `kernel.approval_outside_mcp` for every request, whoever is signed in and however it was asked.

**The approval is for one version of the record.** Where the endpoint takes `If-Match`, the agent must send the `ETag` it read, both when asking and when resending (missing or `*`: `428 kernel.approval_version_required`); the person sees it as `@if_match`. If the record changed before the approved command ran, nothing is done: `412 kernel.approval_outdated` (with the current record in `current` and its version in `ETag` when the endpoint gives them), and the approval is used up. Where the endpoint also takes `If-None-Match` (it creates the record the first time) and there is no record yet, send `If-None-Match: *` instead: the person sees `@if_none_match`, and a record created meanwhile answers the same `412`. An answer that is not one record (a list of settings, a tenant's plan with its usage) gives the version in the field `version`, not in `ETag`. Read the record, then ask again with the new `ETag`, a new `Idempotency-Key` and no `Autoxide-Approval`.

**An approval runs the command at most once.** It is used up just before the command runs, so two resends at the same time run it once, and after a crash in between it is `used` even if the command never finished: resending answers `409 kernel.approval_invalid`; check whether the command took effect, then ask again if it did not. The person who approved it must still be able to approve it when the agent resends: if their account was locked or deleted, or they lost a permission the command needs, nothing is done, the answer is `409 kernel.approval_approver_revoked` and that approval is `expired` for good; ask again without `Autoxide-Approval`. The command runs with no more than you could do when you asked and no more than the person who approved it may do: when it needs something you hold now that falls outside, the answer is `403 kernel.approval_too_narrow`, the approval is used up, and someone who may do it themselves has to decide the next request. What you lack yourself keeps its own error (such as `permission_denied`), whoever approves: asking again changes nothing. A `403` or `404` of an approved command is not kept for the `Idempotency-Key` either. A refusal of the approval step itself is not kept for the `Idempotency-Key`: resending too early, then again once approved, runs the command.

The request carries `details`: `@path` when the summary had to cut a long path or mask an email address or phone number in it, `@if_match` or `@if_none_match`, every query parameter (`?name`), then every top-level field of the body, read from exactly the bytes the agent must send again, so the person sees the whole command that will run. A body field whose name starts with `@`, `?` or `body.` is shown as `body.<name>`. Each value is JSON (texts in quotes), with invisible and direction-changing characters written as `\uXXXX`. A secret reads `"•••"` at any depth: a field the request schema marks `writeOnly` or `format: password`, or a field the schema declares under a name like a password, token, API key, credential or card; a secret map (a webhook's extra headers) keeps its keys and masks every value. Keys inside a free-form object (one the schema does not list, such as message parameters) are never masked by name: what goes out stays visible. A masked value is the part the person cannot check. Nothing is cut: a command with more than 50 fields, or details over 32 KiB, is refused (`422`, `body` `too_large`); split it. A field holding record IDs may carry `labels`, their readable names by ID (the unit behind `org_id` / `org_ids`), only for records the reader may see, read when shown and never stored. `details` appears only when reading one request (`GET /api/v1/kernel/approvals/{id}`, MCP `get_approval`, the `202`, the answer to a decision), and only for the credential that asked (or its owner in a session) and people who may decide it, reaching at least as far as the agent; lists and other viewers get `null`. It is cleared 30 days after the request expired (with the `reason` of a rejection), and when the account of the person who asked is deleted; it is part of that person's data export (`approval_requests`). It is also exported (`approval_requests_about`) and cleared for a user the command names by id, and, through the `privacy` module, for a person without an account it names by email address, phone number or record id (in a command that also names somebody else, only the parts that name the person are exported; `left_out` lists what was left out, by path). A command whose details are cleared and that has not run expires. The record of the decision stays: command, who asked, who decided, when. The command's hash is keyed with the server key, so a database copy does not let anyone guess a body (a password) offline.

Revoking a credential and editing the caller's own small data do not wait.

### Resources and prompts

`resources/list` / `resources/read` and `prompts/list` / `prompts/get`, filtered by permission like tools (a prompt is listed only if the caller may call every tool it leads to). Every signed-in caller can read `autoxide://kernel/llms.txt` and `autoxide://kernel/openapi.json`. Prompts call nothing; arguments arrive inside `<name>…</name>` tags as data.

## Discovery for agents

- `/llms.txt` ([llmstxt.org](https://llmstxt.org)): where OpenAPI and `/mcp` are, authentication, conventions, modules with their own OpenAPI and MCP endpoint. Generated at start; absolute links when `AUTOXIDE_HTTP_PUBLIC_URL` is set. `/llms-full.txt` adds every endpoint (permission, `[approval]`) and every tool.
- `/api/v1/openapi/<module>.json`: one module's endpoints and schemas.
- `/.well-known/api-catalog` (RFC 9727): linkset of the OpenAPI document, overview, reference, health probe and MCP endpoint.
- Multi-step flows (agent key, approval, token exchange) in Arazzo: [`docs/arazzo.json`](../arazzo.json).

<!-- example: llms-txt -->
```bash
curl -sS "$API/llms.txt"
```

<!-- example: module-openapi -->
```bash
curl -sS "$API/api/v1/openapi/auth.json"
```
