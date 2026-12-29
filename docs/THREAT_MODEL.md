# Threat model of the core

Maintainers' model of what an attacker could target in an Autoxide server, today's controls and what is open. Written
with AI assistance from the code as input for outside penetration testing. **Not an audit**; no claim that Autoxide is
free of vulnerabilities. Report problems via [`SECURITY.md`](../.github/SECURITY.md).

- **Date:** 2026-12-09. The core holds no business modules or provider connectors and calls no AI provider (B8).
- **Builds on:** the maintainers' code review and black-box tests of the core on both databases.
- **Method:** [STRIDE](https://learn.microsoft.com/en-us/azure/security/develop/threat-modeling-tool-threats) per trust
  boundary (Spoofing, Tampering, Repudiation, Information disclosure, Denial of service, Elevation of privilege).

## How to read this document

Per boundary: **assets**, **entry points**, **trust assumptions** (a test that breaks one is a finding) and a STRIDE
table: threat → control → residual risk → level. Controls name a code path (`kernel/…` = `crates/kernel/src/…`), a
topic of [`docs/DECISIONS.md`](DECISIONS.md) or a `cargo xtask check` rule. **(to verify)**: described by design or
docs, not traced end to end in code ([list](#controls-to-verify)).

**Level** = residual risk with today's controls:

| Level | Meaning |
| ----- | ------- |
| **High** | A realistic attacker gets another tenant's data, money or an account, or cheaply takes the service down. None at the time of writing. |
| **Medium** | A real gap: control partial, dependent on an operator step, or failing under conditions an attacker can bring about. |
| **Low** | Needs unusual conditions or a trusted insider, or small impact. "None known" rows are Low. |

Earlier findings keep their IDs: `H-`, `M-`, `L-`, `I-`, `P-` (review), `PT-` (test).

## Scope and assumptions

**In scope:** the core as released here — the `autoxide` binary, the kernel (`crates/kernel`), the host layer
(`crates/host`: logs, metrics, traces), the foundation modules in `modules/` ([`docs/MODULES.md`](MODULES.md)), the
CLI, and deployment files (`Dockerfile`, `compose*.yml`, `deploy/`).

**Deployment:** self-hosted. The **operator** runs the binary or container, chooses database, file store and
providers, and sets secrets through configuration. The project runs no service.

**Assumptions** (a test that breaks one is a finding; a setup that does not meet one is an operator issue):

- **The operator is trusted.** Shell, environment, database or backups = everything; controls protect tenants from
  each other and from outsiders, not from the operator. A **database writer is not always the operator** (leaked
  credentials, compromised replica, injection elsewhere); the tamper-evidence rows (audit chain, sealed secrets) are
  about that attacker.
- **TLS is terminated** by a reverse proxy or load balancer; the server speaks HTTP ([`docs/DEPLOY.md`](DEPLOY.md),
  "Put it on the internet"). `AUTOXIDE_HTTP_CLIENT_IP_HEADER` / `AUTOXIDE_HTTP_TRUSTED_PROXIES` are set only when such
  a proxy exists (`kernel/config/http.rs`).
- **Database, file store (directory or S3-compatible) and internal network** are reachable only by the server and the
  operator.
- **Secrets come from configuration.** `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_AUTH_TOKEN_SECRET` are random in
  production; `.env.example` values are refused at startup (`kernel/security/secret.rs`,
  `modules/auth/src/config.rs`). Settings are declared once and read through `ConfigReader` (gate `env-access`);
  per-tenant secrets go through the settings API and are sealed.
- **Memory safety.** `unsafe_code = "forbid"` in every workspace crate (`Cargo.toml`); release builds keep overflow
  checks (overflow is a 500, not a wrap).
- **Both databases.** A control that holds on only SQLite or only PostgreSQL is a finding.

**Modes.** `AUTOXIDE_TENANCY_MODE=single` serves one default tenant and ignores `Host` and the tenant header. `multi`
serves many tenants from one process: most boundaries, the mode to test.

## Assets

| Asset | Where | Why it matters | Boundaries |
| ----- | ----- | -------------- | ---------- |
| Tenant data | tenant-level tables keyed by `tenant_id` (`org_id` for branch data); files under a tenant prefix | A tenant never sees another tenant's data, a branch never another branch's | B1, B2, B4, B6 |
| Personal data | accounts and identities (`auth`), notification addresses and inboxes (`notifications`), `files`, `audit` entries; your modules' personal data | Vietnamese personal data law; export and deletion on request (`GET /api/v1/auth/me/export`, `DELETE /api/v1/auth/me`) | B3, B4, B6 |
| Secrets and keys | `AUTOXIDE_SECRET_KEY` (master key), `AUTOXIDE_AUTH_TOKEN_SECRET`, sealed per-tenant provider secrets, key store `AUTOXIDE_KEY_STORE` (tenant keys), `kernel_data_keys` (audit chain keys) | Forge tokens, open sealed values | B3, B6, B9 |
| Credentials | passwords (Argon2id), TOTP secrets, passkeys, refresh tokens, API keys `axk1_…`, OAuth tokens `axo1_`/`axr1_`, SCIM tokens, one-time tokens (reset, sign-in link, invitation) | Account takeover | B1, B2, B3 |
| Permission model | roles, memberships with conditions, delegations, support grants, record shares, API key scopes, OAuth grants | Elevation of privilege | B3 |
| Audit log | `modules/audit` (keyed hash chain, signed checkpoints outside the database) | Repudiation; incident evidence | B3, B6 |
| Availability | HTTP server, job queue, outbox, database write connection | Shared by every tenant on a server | B1, B2, B6 |
| Provider budgets | SMS and push sends, outbound calls paid by tenant or operator | Cost abuse | B7 |

## Actors

| Actor | Credential | Trusted with |
| ----- | ---------- | ------------ |
| Anonymous visitor | none | one tenant's public routes (sign-up, sign-in, public reads, your modules' public routes) |
| End user | end-user access token | own records; never staff data |
| Tenant staff | access token, optional TOTP / passkey; role permissions, possibly scoped to an organization unit and conditions (IP range, time window) | what the permissions allow, inside their tenant and branch |
| Tenant administrator | as staff, with admin-equivalent permissions | all of their tenant; **not** other tenants ([`SECURITY.md`](../.github/SECURITY.md#what-is-not-a-vulnerability)) |
| Machine / AI agent | API key `axk1_…` (scope ∩ owner's current rights, optional IP fence and record list) | the key's scope; never more than the owner |
| MCP client (OAuth) | access token `axo1_…` from the built-in authorization server | grant ∩ the user's current rights, for one resource (`/mcp`, `/mcp/<module>`, `/api/v1`) |
| SCIM client | SCIM token bound to its creator's current rights; refused once the creator cannot manage SCIM | provisioning within its creator's reach |
| Platform staff | platform-tenant account with `kernel.tenants.*` | operating tenants; entering one only by a time-limited support grant |
| Parent tenant | delegation | a descendant tenant, at a node, with a role's permissions |
| Provider | per-tenant webhook URL + provider signature, to a connector of yours | reporting payments, bank credits, shipment status |
| Operator | shell, environment, database, CLI | everything (out of scope) |
| External module author | code compiled into the binary | everything the process can do (B5) |

## Trust boundaries and data flows

Clients and provider callbacks reach the server over HTTPS through the operator's reverse proxy, which forwards plain
HTTP. B4 runs through every boundary: tenants share one process and, by default, one database.

| Boundary | From → to | What crosses it |
| -------- | --------- | --------------- |
| B1 | client → HTTP layer | REST requests, public requests, event streams, uploads, offline sync batches |
| B2 | agent / client → MCP, OAuth, GraphQL | JSON-RPC tool calls, OAuth authorization flows, GraphQL queries projected onto REST |
| B3 | caller → identity and permissions (kernel + `auth`) | credentials, sessions, keys, grants, step-up, support access |
| B4 | tenant → tenant, branch → branch | tenant resolution, scoped queries, placements, moves, sandboxes, exports |
| B5 | module → kernel, module → module | traits, events, tables, external modules compiled in |
| B6 | core (modules, jobs, outbox) → control database, tenant placements, file store, key store, audit checkpoints | queries, migrations, backups, audit chain, keys at rest |
| B7 | core (jobs) ↔ providers | inbound callbacks, outbound calls (mail, webhooks, OIDC, push, SMS, your modules' providers) to addresses chosen by users |
| B8 | core → AI providers | none: the core calls no AI provider |
| B9 | operator → server | CLI commands, environment, key store, telemetry |

## B1. Client ↔ HTTP layer

**Assets:** API availability; request → tenant mapping; credentials in transit; tenant data in responses; browser
sessions of tenants' websites.

**Entry points:** every route under `/api/v1/` (`docs/openapi.json`; `x-public` marks public ones);
`/api/v1/openapi.json`, `/api/v1/openapi/{file}`, `/api/docs` (opt-in), `/llms.txt`, `/llms-full.txt`,
`/.well-known/api-catalog`, `/`; `/health/*`; `/metrics` (`AUTOXIDE_HTTP_METRICS`, optionally own port
`AUTOXIDE_HTTP_METRICS_ADDRESS`); `GET /api/v1/kernel/events/stream` (SSE); uploads through the server or straight to
S3; `POST /api/v1/kernel/sync/batch` (offline sync); public reads (administrative units); the anti-spam service for
your modules' public forms; signed-link downloads (tenant exports); `GET /api/v1/kernel/domains/allowed`; SCIM routes
(public in OpenAPI, SCIM-token authenticated); inbound provider webhooks (B7); headers `Host`, `Origin`,
`Autoxide-Tenant`, `Authorization`, `Idempotency-Key`, `If-Match`, `traceparent`, the client-address header.

**Trust assumptions:**

- An authenticated request's tenant comes **from the credential**, never from `Host` or a header alone
  (`kernel/data/tenancy/request.rs`).
- A `Host` maps to a tenant only after the tenant **verified** the domain by DNS TXT (`kernel/data/tenancy/domains.rs`).
- Public routes return only data the tenant published; choosing another tenant for a public request (host, header,
  `?site=`) is allowed and exposes only that tenant's public data.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | Pose as another tenant via its `Host` or `Autoxide-Tenant` with one's own credential | Credential's tenant vs header and verified domain → `tenant_mismatch`; only platform staff with `kernel.tenants.operate`, a delegation or a support grant enter another tenant (`kernel/data/tenancy/request.rs`, `modules/auth/src/delegation.rs`, `modules/auth/src/support/`) | None known; 2026-11 test (IDOR, TOKEN) on both databases | Low |
| S | Claim a domain one does not own | DNS TXT `_autoxide-challenge.<domain>`; daily recheck, 3 misses → `failed`; one `verified` row per domain (partial unique index, P-4); race test with a held DNS answer (`kernel/data/tenancy/domains.rs`) | Up to ~3 days of stale routing after a domain changes hands | Low |
| S | Spoof the client address to dodge per-address limits | Address only from the configured header, counted from the trusted proxies (`kernel/http/client.rs`); key = one IPv4 or IPv6 /64 (`throttle::address_key`, gate `address-key`) | Carrier-grade NAT shares limits | Low |
| S | Forge the request origin stored with events (`Delivered::origin`: client address, source port, request id) | Address and port from the same element of the configured header, chosen by the trusted-proxy rule; direct clients: the connection's address and port; never from another header (`kernel/http/client.rs`); request id ≤ 64 of `[A-Za-z0-9-_.:]` (`kernel/http/request_id.rs`) | The request id is the client's own when valid: it links an event to log lines, proves nothing; with only `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, address and port are as trustworthy as that count. IP and port sit in `<module>_events` until cleanup (7 days delivered, 90 dead-lettered) | Low |
| T | Cross-site requests from a browser | CORS: `AUTOXIDE_HTTP_CORS_ORIGINS` list, or `https://<verified domain>` of the same tenant only (`kernel/http/cors.rs`); bearer headers, no cookies | `*` is a documented misconfiguration, logs a warning (L-5) | Low |
| T | Replayed or doubled writes (retries, agents) | `Idempotency-Key` per caller and request: other body → 422, in flight → 409; a body too large to buffer is compared by length only, so a finished key is not replayed (409 `idempotency_key_used_streamed`) (`kernel/security/idempotency.rs`, `kernel/http/idempotency.rs`, `modules/idempotency`: 24 h, hourly cleanup); `If-Match` | None known | Low |
| T | Injection via query parameters, cursors, sort keys, bodies | Bound values (`kernel/data/db/`); cursors carry values, the server picks the column; `ValidJson<T>` + service validation; NUL in URL refused (`kernel/http/mod.rs`) | Hand-written SQL: B6 | Low |
| T | Stored XSS through uploaded files | Streamed under the per-route body limit (`kernel/http/upload.rs`); direct-to-S3 links sign size, type, SHA-256, object re-read on confirm (`modules/files/src/uploads/complete.rs`); server-generated keys with prefix `tenants/<id>/`, `..` and absolute paths refused (`kernel/contracts/storage.rs`); served with `nosniff` + CSP `sandbox` | `files` keeps the client-declared type; inline HTML / SVG relies on `nosniff` + CSP `sandbox` only. The platform tenant has an **empty** prefix (`kernel/data/tenancy.rs` `storage_prefix`), sharing the root with `tenants/…` and scheduled backups under `kernel/backups/`; isolation relies on keys never being user-chosen (none found) | Low |
| R | A caller denies a request | Request id on every response; per-tenant request log (user, API key, actor kind, route template, status, `Idempotency-Key`; `kernel/ops/request_log.rs`); audit chain of every change (B6) | Log is best effort: rows dropped when its queue is full, successful reads not logged on SQLite tenants by default, 14-day retention, public requests not logged, a sync batch is one row (audit still has each change) | Low |
| I | Errors, headers or logs leak internals or secrets | RFC 9457 `Problem`, stable `code`, no stack or SQL; logs hold the route template, never raw path, query or body (`kernel/http/log.rs`); security headers incl. CSP `default-src 'none'; sandbox` (`kernel/http/security_headers.rs`) | `/metrics` is unauthenticated; public exposure is a documented misconfiguration (start warning; `AUTOXIDE_HTTP_METRICS_ADDRESS` gives it a port the operator keeps private) | Low |
| I | Probe which records or fields exist without permission | Shared gate reads `x-permissions`, 403 before body parsing, `If-Match` and lookups (`kernel/http/permission_gate.rs`) | `x-permissions: []` endpoints (any signed-in caller) still validate first | Low |
| D | Large or deep bodies, compression bombs, long arrays | Per-route body limit (`kernel/http/body_limit.rs`); `Content-Encoding` bodies not inflated; JSON depth by the parser (2026-11 DOS group); every JSON array (items) and object (keys) of a `ValidJson` body ≤ `Validate::MAX_ITEMS` (default 1000), counted on the raw bytes before parsing, values serde skips included; MCP tool arguments get the same cap after the JSON-RPC message is parsed (`kernel/http/item_limit.rs`) | Bodies read as raw bytes (SCIM, imports, provider webhooks) set their own caps; GraphQL `variables` and the MCP envelope are bounded only by their byte limits; per-item work inside the cap is the module's budget ([module checklist](MODULE_GUIDE.md#input-size-and-cost)) | Low |
| D | Slow or idle connections | First byte within `AUTOXIDE_HTTP_FIRST_BYTE_SECONDS` (10 s), header read timeout 30 s, idle connections closed, `AUTOXIDE_HTTP_MAX_CONNECTIONS` overall and `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (256) per IPv4 address or IPv6 /56 by the TCP peer, over it closed at once (`kernel/http/server.rs`, `server/per_ip.rs`) | Behind a proxy the peer is the proxy: trusted proxies are not counted, so the per-address cap then rests on the proxy; many addresses together can still fill the overall cap. Volumetric DoS out of scope | Low |
| D | Floods by one client, key or tenant | GCRA per client address (`kernel/http/rate_limit.rs`) and per API key; per tenant (`kernel/http/tenant_rate_limit.rs`) **only if** `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` or the tenant's limit `kernel.api_rate_per_minute` sets one (off by default; platform staff and support access never counted); per-address limit counted per process | A sync batch counts as one request plus one per write against all three limits (writes go through a sub-router with the per-address layer, re-authenticate, and pass the per-tenant layer, like GraphQL fields: `kernel/http/sync.rs`, `kernel/http/inner_call.rs`); a write over a limit gets `429` in its result and does not run. Per-address counting stays per process | Low |
| D | Flood domain lookup with random `Host` | No per-`Host` cache; lookups use the verified-domain snapshot shared with CORS (`kernel/data/tenancy/registry.rs`, `verified_domains.rs`) | Above ~100,000 verified domains, a `Host` outside the snapshot queries the database each time | Low |
| D | Anti-spam cost on public forms | Honeypot, signed form token, single-use nonce (expired ones deleted hourly by the job worker), limits by hashed address; ALTCHA on a blocking thread (`kernel/security/antispam/`); a form route sets a smaller body limit (`Routes::body_limit`) | None known | Low |
| E | Call an endpoint without permission | `Principal::require` in every handler (rule 7) + shared `x-permissions` gate | None known | Low |
| E | See other tenants' or branches' events on the event stream | `StreamHub` filters by tenant, permission and reach (`kernel/event/stream.rs`); limits per user (5), tenant (200), server; SSE re-authenticates and rebuilds the filter every `AUTOXIDE_EVENTS_RECHECK_SECONDS` (10 s): broken credentials or nothing left to receive close it, narrower permissions narrow it (`kernel/http/stream.rs`) | Revocation, removed role or permission, or a failing membership condition takes effect within one re-check interval, not at once; each re-check authenticates once per stream (counted against an API key's rate limit) | Low |

## B2. Agent and query protocols: MCP, OAuth, GraphQL

**Assets:** the same data and actions as REST; the permission model; parity ("an MCP tool or GraphQL field never does
more than REST with the same permission", CLAUDE.md rule 8); user consent to MCP clients.

**Entry points:**

- `POST /mcp` and `/mcp/<module>` (Streamable HTTP, JSON-RPC): `tools/list`, `tools/call`, `resources/*`, `prompts/*`,
  tasks, elicitation (`kernel/http/mcp.rs`, `kernel/http/mcp/`); manifest `docs/mcp-tools.json`.
- OAuth 2.1 authorization server for MCP clients (`modules/auth/src/oauth/`, `modules/auth/src/http/oauth.rs`):
  `/api/v1/auth/oauth/authorize|token|revoke|register`, `/.well-known/oauth-*` (`kernel/http/oauth.rs`).
- `POST /api/v1/graphql` (on by default; `kernel/graphql/`, `kernel/http/graphql.rs`).

**Trust assumptions:**

- MCP and GraphQL authenticate exactly like REST (access token, API key or OAuth token) in a layer before protocol
  code; OAuth tokens are bound to one resource (RFC 8707 audience).
- A tool handler is a thin adapter calling the REST handler's service function, passing the `Principal` whenever REST
  limits that permission by scope.
- A GraphQL field has no resolver: it runs the REST handler in-process through the module router and all its gates.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | Tool calls without or with a forged credential | REST's authenticator, 401 before protocol handling (`kernel/http/mcp.rs`, `kernel/data/tenancy/request.rs`); audience check `admit_audience` | None known | Low |
| S | DNS rebinding against a local MCP client | `Origin` checked against CORS's `OriginGrant`; tenant-domain origins bound to their tenant (`kernel/http/mcp/transport.rs`) | None known | Low |
| S | Malicious MCP client tricks consent or steals the code | PKCE `S256` required, public clients only, no client secrets; client known by a metadata document fetched through the SSRF filter (≤ 5 KB, no redirects) or dynamic registration; consent per grant lists permissions; token = grant ∩ user's current rights, re-read every request (`modules/auth/src/oauth/`) | `client_name` and redirect URIs are client-chosen: the consent screen (separate repository) must show the redirect host; passkeys and OAuth flows not tested end to end in a browser | Low |
| T | A tool writes outside the caller's scope (branch, own records) | Gate `mcp-principal`: a tool whose permission REST checks by scope must use its `Principal` (`crates/cli/src/mcp_principal.rs`); tools call services, not tables | Textual gate: permissions via variables and named handler functions not checked (documented) | Low |
| T | Money or destructive actions from a stale session | Step-up applies to tool calls as to REST (`kernel/security/access/`, `modules/auth/src/step_up.rs`) | API keys and agents get no step-up; sensitive agent actions go through approvals (B3) | Low |
| R | Agent actions not attributable | One request-log row per tool call (`mcp:<tool>`, no parameters) with API key or OAuth client; changes in the audit chain with actor and key (`kernel/ops/request_log.rs`) | None known | Low |
| I | `tools/list` reveals what the caller may not use | Tools, resources, prompts filtered by permission; a forbidden tool answers like a missing one (`kernel/http/mcp.rs`) | An OAuth token lacking a scope the user holds gets `insufficient_scope` (403), revealing the tool | Low |
| I | List tools return more rows than REST | Same `limit` / `cursor` / `pagination` as REST | None known | Low |
| I | Tool results steer the calling agent (indirect prompt injection) | User-written text wrapped in untrusted-text markers (`kernel/untrusted.rs`) | Depends on the agent honouring them | Low |
| D | One GraphQL request fans out into many REST calls | No batching; nesting checked before parsing; ≤ 20 root fields, depth ≤ 10, complexity ≤ 1,000 after fragment expansion, body ≤ 64 KiB; per request ≤ 50 REST calls, ≤ 4 concurrent, ≤ 32 MiB output (`kernel/graphql/limits.rs`, `settings.rs`, `execute.rs`); each inner call re-authenticates (result not copied, `kernel/graphql/execute.rs`) and counts against per-address, per-key and per-tenant limits (`kernel/http/graphql.rs`) | One 64 KiB request can still cost 50 authentications and handler runs and 32 MiB output; new code, no outside test yet | Low |
| D | Mass dynamic client registration | Off by default (`AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION`); when on, per-address hourly cap and body limits on `POST /oauth/register` (`modules/auth/src/oauth/mod.rs`) | Clients stored in the platform tenant; hourly `auth.cleanup` removes a client never used within 30 days or unused for 90 (`modules/auth/src/cleanup.rs`) | Low |
| E | A tool or GraphQL field exceeds REST with the same permission | Rule 8; `mcp-principal` gate; GraphQL fields re-authenticate and run the REST router with permission gate, tenant limit, approvals, limit checks (`kernel/http/mod.rs`, `kernel/graphql/execute.rs`) | Tools not yet linked to REST `operationId` one by one: parity checked by review and tests, not mechanically | Low |

## B3. Identity, sessions and permissions

`auth` is a module, but its guarantees are kernel-level here; covered with the kernel access layer
(`kernel/security/access/`).

**Assets:** accounts, passwords, second factors, sessions, API keys, OAuth grants, SCIM tokens; permission catalog,
role assignments and conditions; delegations and support grants; the organization tree.

**Entry points:** `/api/v1/auth/*` (sign-in, refresh, logout, MFA, passkeys, sign-in links, reset, invitations, OIDC,
SCIM, API keys, roles, delegations, support grants and requests, view-as); `/api/v1/kernel/*` (settings, shares,
approvals); jobs and automations acting as a user.

**Trust assumptions:**

- A business module checks permissions only through `Principal` and never depends on `auth`.
- Jobs and event handlers take their tenant from the stored row, not from a request.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | Forged access tokens (`alg` confusion, other tenant's `tid`) | Hand-written JWT, `HS256` only, constant-time signature check, per-tenant derived key (`modules/auth/src/token.rs`); checked against a live session (`modules/auth/src/access.rs`); 900 s lifetime by default | The default tenant signs with `AUTOXIDE_AUTH_TOKEN_SECRET` itself, not a derived key; 47 TOKEN cases per database passed | Low |
| S | Stolen refresh token | Rotation with families; reuse revokes the family (`modules/auth/src/session/`); only a hash stored | None known | Low |
| S | Password guessing | Argon2id, OWASP parameters (`modules/auth/src/password.rs`); breached-password check (`modules/auth/src/breached.rs`); throttling per email + address with a wider per-email cap, counted in the database (`modules/auth/src/session/throttle.rs`) | The per-email cap lets a stranger lock one account out of password sign-in for a while | Low |
| S | Second-factor bypass | TOTP codes single-use per step, recovery codes (`modules/auth/src/mfa/`); consecutive wrong codes capped per account across every path, with a growing pause (`mfa/guard.rs`); roles requiring two-step sign-in also apply in delegations and support access; passkey-only accounts must use the passkey; passkeys via `webauthn_rp`, single-use ceremonies | Passkeys and OIDC not tested end to end in a browser | Low |
| S | One-time tokens (reset, verify, sign-in link) reused or moved between tenants | 32 random bytes, SHA-256 stored, purpose- and tenant-scoped, consumed atomically (`kernel/security/tokens.rs`); link tokens carry the tenant (`kernel/data/tenancy/link_token.rs`) | The tenant in a link token is chosen by whoever writes it: an external module that skips checking the raw part would open that tenant (declared reason, counted)  | Low |
| S | API keys used elsewhere or beyond their owner | Key = scope ∩ owner's current rights, optional record list and IP / CIDR fence, SHA-256 at rest, rotation (`modules/auth/src/api_key/`); keys cannot create keys, SCIM tokens or sign-in providers (P-1, `auth.session_required`); a key lists and revokes only itself; revoking another person's key needs covering its owner's permissions (#572) | None known | Low |
| S | "View as" used to act as another user | Read-only, short-lived, viewer in `act`, no refresh token, separately derived signing key; the viewed user gets a mail naming the session, every request is in the request log under `view_session_id` and answers with `Autoxide-View-As` (`modules/auth/src/view_as.rs`, `token.rs`) | None known | Low |
| T | Grant more than one holds, to others or oneself | "Only grant what you hold", also to oneself, scope compared everywhere, one 403 code; SCIM changes judged by the token creator's rights, SCIM group members wait for approval, a raised account loses its old ways in | None known | Low |
| T | Decide on an organization unit outside the tenant | `OrgTree::contains` / `ensure_exists`; closure table (`kernel/data/tenancy/org_tree.rs`) | Rows that point at unknown units (made before this check existed) still show to tenant-wide readers | Low |
| T | Change configuration at runtime | `Setting` + `ConfigReader` (gate `env-access`); per-tenant secret settings write-only and sealed (`kernel/contracts/provider.rs`, `kernel/data/tenancy/settings.rs`); tenant settings changes audited | An API key with `kernel.settings.manage` can turn step-up off for the tenant (by design: keys get no step-up) | Low |
| R | Security actions leave no trace | Sign-in, role changes, grants, delegations, support access, key changes go to the audit chain; support access needs a reason; the tenant sees support grants in its own audit (`modules/auth/src/support/`) | `legal_request` support grants can be withheld from the tenant's audit (`withhold_notice`) until the platform lifts the flag, and remain possible when the tenant set support access to `disabled` — by design for lawful requests | Low |
| I | Personal data in logs and limiter tables | No bodies, tokens, query strings or raw IPs in logs; IPs stored for audit hashed with keyed HMAC by /24 or /64 (`kernel/security/ip_hash.rs`); phone numbers masked in logs; limiter keys (IPv4, IPv6 /64, phones, emails) stored as HMAC-SHA256 under a per-tenant key derived from the root key (`kernel/security/throttle.rs`) | Counters stored before the change restarted from zero once (accepted). With `AUTOXIDE_SECRET_KEY` unset (development servers only) the root key is in the database, so a dump can recompute the keys | Low |
| D | Limiter tables grow without bound | The job worker's hourly clean-up (same pass that deletes old jobs) runs on every database and deletes, in every `<module>_throttle` table (from the catalog, turned-off modules included), unblocked rows whose window started over 25 hours ago; windows ≤ 1 day (`kernel/security/throttle/purge.rs`); idempotency rows expire after 24 h | A blocked key keeps its row until the block ends | Low |
| D | Outbox / job poll load | Idle pass = one `EXISTS` per database; graceful stop between batches | None known | Low |
| T | Jobs or events processed twice or by two workers | Jobs claimed with `SKIP LOCKED` (PostgreSQL) or one atomic statement (SQLite) behind `Claim` (`kernel/job/claim.rs`); events written in the business transaction, claimed with a conditional update (`kernel/event/outbox.rs`, `dispatcher.rs`); subscribers tolerate redelivery | No multi-server CI test yet | Low |
| E | A narrow principal reaches admin actions | Permissions `<module>.<action>`, scopes per organization unit, membership conditions (IP range, time window) checked every request, `Principal::only` and `bounded_by` for automations (scope snapshot) (`kernel/security/access/bound.rs`) | Paths without a request have no client address: IP-range conditions cannot apply there. Work that writes later as a person (`PrincipalSnapshot::recheck`, `Rights::Acting`) applies time-window conditions at run time; standing checks (`principal_of`, `Rights::Standing`: inviter, SCIM owner, a unit's webhook) treat conditions as met. Work that writes as a person (`Rights::Acting`) started from a sign-in session stops at its next recheck once that session ends, through `Authenticator::session_active` (module `auth`: signing out, signing out everywhere, a password change or a lock ends the session; an expired session still counts as live). Support access ignores conditions | Low |
| E | Re-sent approved agent commands run wider than approved | The agent's reach is kept with the request; the approved run is bounded by it and by what the person who approved may do (`Principal::bounded_by`, key fence included), and that person must still cover the command's permissions (`kernel/ops/approvals/who.rs`) | An approver who came in from another tenant (delegation, support, platform staff) is not asked again at the run | Low |
| E | Money or destructive actions with a stolen old session | Step-up: `destructive` / `money` permissions only within `AUTOXIDE_AUTH_STEP_UP_MINUTES` of sign-in or `POST /me/reauth`; tenant may require a second factor (`acr`, RFC 9470) (`modules/auth/src/step_up.rs`) | API keys exempt (approval path instead) | Low |
| S | Design trade-offs in account recovery and sign-in (reviewed 2026-12) | After an email change the old address gets a "this was not me" link valid 7 days; confirming a new address does not lock out an account that registered with it first; removing a passkey needs a session, not a fresh sign-in; a client may opt out of OIDC browser binding (`bind_browser: false`) | Deliberate, for usability; an operator needing more has users sign in again before removing a passkey | Low |
| E | Platform staff read a tenant without consent | Entering needs a time-limited support grant with a reason; per tenant `per_request` (default: tenant approves each), `standing` or `disabled` (`modules/auth/src/support/policy.rs`); `read` grants keep only `risk = read` permissions | `legal_request` grants (R row) | Low |

## B4. Tenant ↔ tenant and branch ↔ branch

**Assets:** tenant data and files; which database and file store hold each tenant; placement connection URLs; domain
→ tenant mapping; tenants during a move, split or merge; sandboxes; exports.

**Entry points:** every tenant-level query; `autoxide tenant move|split|merge` and the platform-only REST / MCP
endpoints for placements, moves and relocations (`kernel/data/tenancy/placements*`, `moves*`, `relocate*`; permissions
`kernel.placements.read`, `kernel.tenants.move`, `kernel.tenants.relocate`); each tenant's domain endpoints; sandboxes
(`kernel/data/tenancy/sandbox*`); tenant exports (`kernel/data/tenancy/exports*`); record shares.

**Trust assumptions:**

- Every tenant-level table has `tenant_id`; module code reaches the database only through `tenant.db()`, which adds the
  tenant filter itself (`kernel/data/db.rs`), also when the tenant has its own database (defence in depth).
- Only platform-tenant accounts can move, split, merge or erase tenants (`require_platform`); staff who entered a
  tenant through support access cannot.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| I | A query forgets the tenant filter | Structural: `#[derive(Record)]` records; `tenant.db()` filters every read, write, join and subquery on tenant tables and refuses inserts for another tenant (`kernel/data/db.rs`, `kernel/data/db/`); modules may not use `sea-orm` / `sea-query` (gate `wrapped-libraries`); remaining kernel `TenantScoped` code under gate `tenant-scope` (`crates/cli/src/tenant_scope.rs`) | Escape hatches: hand-written `db.sql(…)` (a runtime guard requires `<table>.tenant_id = :tenant` on each table use, documented as secondary), `sweep_all_tenants(&REASON)` sweeps (each under a declared `CrossTenant` reason, listed in `xtask/cross-tenant-baseline.txt`), kernel code still on the query builder (`throttle.rs`, `tokens.rs`, `transfer`, `backup`) | Low |
| I | A branch sees another branch's data | `org_id` on unit-level data, scopes per unit, `OrgTree` closure table; unit-level events carry `org_id` | Modules that filter by `Principal::grant_map()` themselves get raw role grants with neither fence applied, so they must apply the unit fence (`fence`) and record fences (`has_record_fence`) themselves (prefer `check` / `scope`); module tests on `Outbox::standalone` do not check `org_id` | Low |
| I | Record shares leak to the wrong person | Shares cannot grant what the sharer lacks; key-scoped records fenced on every path that ignores shares (`kernel/security/access/share.rs`) | Offline sync follows shares like lists do; a device drops a record when its share ends, except after losing a role or unit membership (the app reloads the list); deleting a unit does not clean shares to it | Low |
| I | A branch-scoped person gets every branch's events via an outbound webhook | `webhooks.manage` is scoped and an endpoint belongs to a unit (`org_id`): creating or changing one needs `webhooks.manage` and each event's stream permission at that unit (whole tenant for a whole-tenant endpoint). A unit endpoint has an owner with a rights snapshot; per event the fan-out delivers only events naming a unit inside the branch while the owner (current rights within the snapshot) holds `webhooks.manage` and the stream permission there; a lost account, permission or revoked credential pauses it (event `webhooks.endpoint_paused`). For a whole-tenant endpoint, changing address or events or re-enabling also needs the stream permission of every event it receives, and revoking the API key / OAuth grant that created or pointed it pauses it. Lists and deliveries filtered by scope (`modules/webhooks/src/scope.rs`, `delivery.rs`, `service.rs`) | Whole-tenant endpoints have no owner and keep receiving every branch's events after their (session) creator leaves (tenant configuration, by design); endpoints made before this release became whole-tenant endpoints — administrators should review them (upgrade notes); an event with no stream permission needs only `webhooks.manage` at that unit; a delivery queued before the owner lost access is still sent during its retries (50 attempts over about a day and a half: 39 hours of nominal waits, 19.5 to 39 with jitter; sends to one endpoint are capped at `AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY` at once, default 2, with per-endpoint backoff of 5 seconds doubling to 5 minutes after repeated failures, so a delivery may wait longer inside that window) | Low |
| S | A tenant administrator triggers a move or relocation | `require_platform` + `kernel.tenants.move` / `relocate` (`kernel/data/tenancy/moves/http.rs`, `relocate/http.rs`) | None known | Low |
| T | Data lost or duplicated in a move | Dry run by default; preflight (schema version, running moves); copy as a job through state phases; tables copied by `tenant_id` with typed columns (`kernel/data/tenancy/moves/`, `kernel/data/transfer/`) | Moves under load and dedicated-database placements not covered by the 2026-11 test | Low |
| I | A split or merge shows one tenant's data to the other, or lifts a restriction | Only rows that go, that a row which goes uses, or that bind the branch are copied (`relocate/resolver.rs`); a file both sides use gets its own content per tenant and stays hidden or private as it was (`modules/files/src/relocation.rs`); old links follow the data only where a module opts in, and never for sign-in links (`moved_links.rs`) | A module that declares `used_by` or a job's record wrongly; the plan counts what is copied | Low |
| T | A split or merge breaks references | Per-table relocation policy per module (`Manifest::relocation`, `kernel/data/tenancy/relocate/policy.rs`); a run is blocked while any installed module leaves a table undeclared (`relocate/declared.rs`) | A module that declares a table wrongly; the test kit (`relocation_violations`, `split_tenant`, `merge_tenant`) helps it find out | Low |
| I | Placement credentials disclosed | Connection URLs and own-storage settings sealed, bound to the placement id (`kernel/data/tenancy/registry.rs`, `registry/storage.rs`) | None known | Low |
| I | A sandbox copies personal data | Copies configuration and, if asked, up to `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS` products (≤ 1,000); stays on the source's placement and expires (`kernel/data/tenancy/sandbox.rs`, `sandbox/service.rs`) | "Configuration and products only" per module **(to verify)** | Low |
| S | A real tenant gets a sandbox's fake partner result (SMS or push "sent") | Every partner contract wrapped by the kernel (`kernel/data/tenancy/sandbox/partners.rs`), deciding by the tenant in the registry, never by a reference's shape | None known | Low |
| I | Tenant export leaks secrets or other tenants' data | Omits job queue, outbox, secret columns and tables a module declares unexported (`Manifest::unexported_tables`: rows whose mere presence would disclose a person) and the tables that `follow` them or are `handled_by` them; jobs queued hidden from the tenant's staff (`EnqueueOptions::hidden`, mail with a private recipient) are left out of the dead-letter list, its retry and the tenant's view of a split / merge; download needs a signed-in request or a 24-hour signed link; platform staff only via a valid support grant (`kernel/data/tenancy/exports.rs`) | Every sealed value (`sealed:`) is written as `null` whatever the column; one-way hashes are left out **by column name** (`_hash`, `_token`, `secret`, `sealed`, `password` in `kernel/data/transfer.rs`), so a hash column named otherwise is exported | Low |
| I | A bulk export file (many rows, maybe personal data) reaches someone who may not see it | The job reads as the person who asked, checked again before each page; the file is under the tenant's prefix of the file storage, served only to that person, and only while they still reach everything they reached when it was started: grants, fences, roles, units of their branches, record shares, and for a "selected records only" key the same key (`kernel/ops/exports/reach.rs`); entered or viewing callers refused; `no-store`; each download audited; deleted after `AUTOXIDE_EXPORT_RETENTION_DAYS`, with the account, and on a split or merge | A module's `ExportHandler` that reads around its own scoped list; a record moved to another unit or owner on its own closes no file; a downloaded copy is out of reach; backups that include files keep one as long as the backup | Low |
| T | A cell of a CSV file runs as a formula in the reader's spreadsheet | Text cells that would run get a leading `'`, also inside a cell after a `;`, a tab or a line break (`kernel/ops/imports/csv.rs`), in exports, import errors, templates and the audit export | Spreadsheets with other triggers, or set to split at another character | Low |
| D | Too many open pools | ≤ `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` pools, least recently used dropped (`kernel/data/tenancy/registry.rs`) | None known | Low |
| D | Stale caches after suspension or domain removal | Invalidated at once on the changing server; elsewhere within `AUTOXIDE_TENANCY_CACHE_SECONDS` | Up to one TTL on other servers | Low |
| E | A tenant reaches another tenant's database or control-plane tables | A placement is opened only for the tenant found from credential, header or verified domain; no tenant-supplied connection strings; control-plane tables (tenants, domains, placements, moves) in the control database, reached only through platform-only services (`kernel/data/tenancy/admin.rs`) | None known | Low |

## B5. Module ↔ kernel

**Assets:** each module's tables and invariants; contracts between modules (`api` traits, events); the public Rust API
used by external modules.

**Entry points:** a module's routes, tools, event subscriptions, jobs; `context.require::<dyn Trait>()`;
`Autoxide::new().module(…)` for external modules (`crates/app/src/lib.rs`).

**Trust assumptions:**

- Modules here follow the boundary rules enforced by `cargo xtask check`: only `pub mod api` and `pub fn module(…)`
  exposed, no import of another module's internals, no database queries in handlers, no environment reads. `cargo
  autoxide check` (`crates/cli/src/check.rs`) runs the same rules on an external module — when its author runs it.
- A module owns its tables (`<module>_…`): no cross-module foreign key or join (rules 1 and 4); the testkit checks this
  from the schema.
- **External modules are trusted code**, compiled into the same process with the same connections and keys.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | A module poses as another to publish events or provide a trait | Event names carry the module prefix, declared via `Manifest::events`; traits registered once at start (`kernel/module/registry/`) | In one process this is code review, not a runtime boundary | Low |
| T | A module writes another module's tables | Per-module table prefix, testkit ownership test, `cargo xtask check` boundary rules | External modules: only if their author runs `cargo autoxide check` | Low |
| T | Invariants broken by races (overselling, double coupon use, double settlement) | Atomic bounded updates and conditional claims ([Money](MODULE_GUIDE.md#money) in the module guide); concurrency tests on both databases | Your business modules must use and test the same patterns on both databases | Low |
| T | Subscribers trust event payloads blindly | Subscribers re-read state from own tables or the publisher's trait; tolerate redelivery | None known | Low |
| R | Changes through a module untraceable | `audit` subscribes to every event, appends to a keyed hash chain (`modules/audit/`) | None known | Low |
| I | Personal data left after account deletion or partial export | Modules register personal data for export and deletion (`PersonalData`, `SubjectData` for people without an account; `kernel/module/contribute.rs`); `auth.user_deleted` never given up on; a module that fails to erase a person without an account fails the whole call | Each new module must register; no gate checks it **(to verify)** | Low |
| D | A turned-off module still reachable | Serves no routes, tools, jobs or events (`kernel/module/`, [`docs/MODULES.md`](MODULES.md)) | None known | Low |
| E | Experimental modules weaken the core | Off by default; official modules never depend on experimental ones; none shipped with the core is experimental | Your experimental modules get less review | Low |
| E | An external module bypasses kernel checks | None at runtime (no in-process sandbox in Rust); the [module guide](MODULE_GUIDE.md) asks for `Principal`, `tenant.db()` and `api` contracts | Installers must review external modules like any dependency | Low (operator's choice) |

## B6. Core ↔ database and file storage

**Assets:** all data at rest; schema integrity; backups; migration history; the audit chain; keys and sealed secrets
at rest.

**Entry points:** the server's connections (read pool and write connection per database); the file store;
`autoxide migrate`, `backup`, `restore`, `copy`, `secrets reseal`, `keys *` (B9); scheduled backups to the file
store; the tenant export job.

**Trust assumptions:** only the operator reaches database files, credentials, the file store and backups; every
feature runs on SQLite and PostgreSQL.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| T | A request writes through the read connection | Read handles read-only on both databases (SQLite `read_only`, PostgreSQL `BEGIN READ ONLY`); the `db.sql` guard refuses statements changing the session, transaction or temporary tables (`kernel/data/db/sql/session.rs`) | The guard reads text; the real boundary would be a read-only PostgreSQL role (an operator step today); SQLite `mode=ro` can still write the temp schema | Low |
| T | SQL injection in hand-written statements | `db.sql` with named bound parameters (`kernel/data/db/sql.rs`); raw SQL only where measured, reason in [`docs/DECISIONS.md`](DECISIONS.md); `cargo xtask check` counts uses | The renderer also replaces `:name` inside string literals (wrong query, not injection) | Low |
| T | Two processes migrate at once | Migration lock: PostgreSQL advisory lock, OS file lock for SQLite (`kernel/data/migration/lock.rs`); released migrations never edited | None known | Low |
| T | Undetected edits to audit rows | Hash chain; each new row and chain head is an HMAC under a per-tenant chain key in `kernel_data_keys`, wrapped with the installation key from `AUTOXIDE_SECRET_KEY` (`modules/audit/src/chain.rs`, `kernel/security/keys/`); signed Ed25519 checkpoints every 15 minutes outside the database when `AUTOXIDE_AUDIT_ANCHOR_DIR` is set (`modules/audit/src/anchor.rs`); compared by `autoxide doctor` and `autoxide task audit.verify_anchors` | Without checkpoints (off by default) a database writer can restore an older signed head and drop later entries, or restore an older consistent copy. With them: **the `audit.anchor` schedule is in the same database, so a writer can block the job, cut the chain back to the last checkpoint and unblock it without a trace** if the block lasts under the 45 minutes after which `doctor` reports entries without a checkpoint (24 hours while a tenant moves; no signed heartbeat yet); the public key is inside the checkpoint, so outsiders cannot pin it; with `AUTOXIDE_SECRET_KEY` unset (development only; required in production) whoever reads the database can compute the chain key (`doctor` warns) | Medium |
| T | A sealed secret swapped in the database | AES-256-GCM bound to purpose, tenant and row (`kernel/security/seal.rs`) | Values without the `sealed:` prefix are refused, but placement URLs (`kernel/data/tenancy/registry.rs`) still accept a plaintext URL written by hand into the control-plane table | Low |
| R | Operator database actions unrecorded | Out of scope (trusted operator) | — | Low |
| I | Secrets readable from a database dump | TOTP secrets, webhook secrets, provider keys, placement URLs sealed (`kernel/security/seal.rs`), rotation with `autoxide secrets reseal`; tenant keys in a key store outside the database (`AUTOXIDE_KEY_STORE`, `kernel/security/keys/`); erasing a tenant destroys its key | `AUTOXIDE_SECRET_KEY` is required in production (`https://` public URL) and in `multi` mode: no start without it (`kernel/ops/builtin.rs`). A development server may run without it, the master key then in the database and its backups (`doctor` warns); once it is set, `secrets remove-generated-key` removes the generated key when no encrypted value needs it (`doctor` warns while it stays) | Low |
| I | Personal data from a dump or stolen backup | Backup directory `0700` (`kernel/data/backup.rs`); passwords hashed; secrets sealed | **No field-level encryption of sensitive personal data** (key hierarchy exists, field codec not built); **backups not encrypted by the server**; scheduled backups go to the shared file store under `kernel/backups/` (`kernel/data/backup/scheduled.rs`; possibly S3) where `0700` does not apply; encrypting before off-site copy is an operator step ([`docs/OPERATIONS.md`](OPERATIONS.md#encrypted-off-site-backups)) | Medium |
| I | `autoxide copy` mixes data into a used database | Target must be new; one transaction; same schema version (`kernel/data/transfer/`) | None known | Low |
| D | SQLite write contention | One write connection, writes queued in the application; no `busy` error under 1,024 connections (2026-11) | Capacity per database: [`docs/CAPACITY.md`](CAPACITY.md) | Low |
| D | Unbounded lists or deep offsets | Keyset pagination only (`Find::page`, no `OFFSET`), index per sorted column; gate `api-unpaged-list` | Older lists still in `xtask/api-shape-allow.txt` | Low |

## B7. Core ↔ external providers

**Assets:** per-tenant provider credentials; outbound webhook secrets; the server's network position (SSRF); in your
modules, money flows (the core never holds end users' money), shipment state, tax invoices.

**Entry points:**

- **Inbound:** the core ships no provider connector, so no inbound provider route. The kernel gives your modules the
  pieces (`kernel/contracts/inbound.rs`: per-tenant webhook addresses, body and rate limits; `kernel/security/secret.rs`: signature helpers; bodies as `RawBody` under the
  route's body limit, `kernel/http/raw_body.rs`).
- **Outbound:** mail (`modules/mail`, tenant SMTP), outbound webhooks (`modules/webhooks`, Standard Webhooks
  signatures), OIDC discovery, OAuth client metadata documents, web and mobile push (`WebPushSender`,
  `MobilePushSender`), SMS (`SmsSender`), your modules' providers.
- **Addresses chosen by users:** webhook targets, OIDC issuers, SMTP hosts, push subscription endpoints, OAuth client
  ids, `return_url`s of outside flows in your modules.

**Trust assumptions:**

- Every provider account belongs to and is configured by a tenant; the server never falls back to another tenant's
  account (`kernel/contracts/provider.rs`).
- No connector ships for SMS, push, payments, carriers or other partners; yours follows
  [`docs/guides/provider-adapters.md`](guides/provider-adapters.md).

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | Forged provider callbacks | Tenant found first from an unguessable per-tenant token in the address; the module's `InboundReceiver::check` verifies the signature with that tenant's secret before anything is stored; after a split or a merge each tenant the address leads to is asked with its own secret (`kernel/contracts/inbound/`) | `check` is written by each connector of yours; none ships with the core | Low |
| T | Replayed callbacks | The kernel remembers each callback (address, provider's id) for 30 days in the transaction that stores it, on every tenant after a split; a repeat gets the first answer and stores nothing. Outbound webhooks carry a unique id per delivery | A callback older than 30 days is new again unless `check` refuses an old signing time: per-connector review | Low |
| I | Provider secrets leak | Secret settings sealed per tenant and row, write-only via the settings API (`kernel/contracts/provider.rs`) | None known | Low |
| I | Open redirect after an outside flow (payment, identity check) | None needed in the core: no core route takes a `return_url` | Your modules taking a `return_url` must allow only `https://` on a verified tenant domain or a listed origin | Low |
| I | SSRF: the server calls internal addresses | Shared filter `kernel/security/net.rs`: non-public IPs refused at save; names resolved through `PublicOnly` at connect time (DNS rebinding); `PublicPeer` checks the address each connection reached, IP literals included, before a byte is sent (providers for tenant-chosen addresses, outbound webhooks); redirects off; system proxy ignored; used by outbound webhooks, mail transport, OIDC, OAuth client metadata, providers; non-HTTP protocols resolve once and connect to that IP | Webhooks keep the first 2048 bytes of the receiver's answer and show them to `webhooks.manage` (`GET /api/v1/webhooks/deliveries/{id}`): with `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`, an endpoint aimed at an internal service lets its manager read the start of that service's answers to a signed `POST` | Low |
| I | Web push to internal addresses | Subscription endpoints must be `https` on a host in `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` (the browsers' push services by default; no IP, no userinfo, default port), checked when saving and again when sending; the `WebPushSender` contract requires public-IP connections and no redirects (`kernel/contracts/push.rs`) | No real web push sender ships here; a broad suffix in the list widens what is allowed | Low |
| D | Outbound calls hang or return huge bodies | `http_client` with timeout, no redirects; bodies capped by `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES`; webhooks read ≤ 2048 bytes of an answer, chunk by chunk; webhook bodies capped per route | None known | Low |
| D | SMS cost abuse (paid by the tenant) | ≤ `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` notifications per recipient and hour; phone verification codes (`auth`) capped per account, per number in the tenant, per tenant (`AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT`) and per number across tenants (`AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`) | No server-wide total: many tenants that let anyone sign up multiply the total; your SMS connector should cap spending | Low |
| E | Provider calls inside a write transaction lock the database | Rule: no network call inside a write transaction (`CLAUDE.md`, data rules) | Review only, no gate | Low |
| E | Outbound webhooks leak events the receiver's owner may not see | Creating one needs the event's stream permission at the endpoint's unit; a unit endpoint receives only that branch's events while its owner may see them; an event with personal data also needs its `personal_permission`, to subscribe, re-point or turn on an endpoint and to read the payload of a delivery; payloads signed (`modules/webhooks/src/signature.rs`) | See B4 | Low |

## B8. Core ↔ AI providers

Nothing crosses: the core has no model contract, provider connector or AI setting. AI agents calling the core as API
and MCP clients are covered by B1–B3. A module of yours that calls a model adds this boundary to your threat model:
keep the model's rules apart from the data it reads, treat its output as untrusted, let a person decide what it
drafts.

## B9. Operator ↔ server

**Assets:** environment and secrets; key store; the CLI's power over every tenant; logs, metrics, traces.

**Entry points:** the `autoxide` CLI (`docs/cli.json`; includes `migrate`, `backup`, `restore`, `copy`, `upgrade`,
`rollback`, `secrets reseal`, `keys`, `tenant *`, `placement *`, `user create|invite|reset-mfa|remove-passkeys`,
`initial-password`, `jobs failed|retry`); environment variables, including `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` /
`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` (creates an administrator at start); OTLP export and log drain
(`crates/host`).

The operator is trusted: this boundary is about **mistakes** and **what leaves the server** through telemetry.

| STRIDE | Threat | Control | Residual risk | Level |
| ------ | ------ | ------- | ------------- | ----- |
| S | Weak or example secret in production | Example values refused at start; minimum length (`kernel/security/secret.rs`); `autoxide doctor` reports configuration problems | `AUTOXIDE_SECRET_KEY` may still be unset (B6) | Low |
| T | A CLI command hits the wrong tenant or database | Dry run by default for moves; preflight checks; `copy` refuses a used target; migrations locked | None known | Low |
| T | Concurrent key operations corrupt the key store | Key files written without overwrite, fingerprints recorded (`kernel/security/keys/`) | `keys rotate-kek` during a tenant erase can write back the destroyed key file (do not run them together) | Low |
| R | Operator recovery invisible to the tenant | `user reset-mfa` and `remove-passkeys` run through the services as the system actor and emit events (`modules/auth/src/recovery.rs`) | Direct database actions unrecorded (trusted) | Low |
| I | Telemetry leaks tenant data | Spans carry the route template and tenant id, not the raw path; metric labels a small fixed set (method, route, status); phone numbers masked in logs (`crates/host/`, `kernel/http/log.rs`) | A client's `traceparent` only becomes a link of the request span; with `AUTOXIDE_OTEL_TRUST_TRACEPARENT=true` (behind the operator's own gateway) it becomes the parent | Low |
| D | Background work stops unnoticed | `autoxide doctor` checks database, migrations, master key, keys, audit chain and checkpoints, backup age; `autoxide jobs failed` / `retry`; metrics and alerts ([`docs/OPERATIONS.md`](OPERATIONS.md#monitoring)) | None known | Low |

## Out of scope

- The operator (shell, environment, database, file store, backups); misconfigurations listed in
  [`SECURITY.md`](../.github/SECURITY.md#what-is-not-a-vulnerability) (CORS `*`, public `/metrics`, rate limits at
  `0`, client-address header without a proxy, unset secrets).
- Volumetric DoS (cheap single-request amplification **is** in scope).
- Administrators doing what administrators may do in their own tenant.
- User interfaces and SDK consumers (separate repositories), the reverse proxy, TLS configuration, OS, container
  runtime, DNS of tenants' domains.
- Your own business modules and provider connectors; real provider accounts and their security.
- External modules compiled in by an installer.
- Supply chain beyond `cargo deny`, `gitleaks`, and pinned actions: a release is a git tag, not signed, which you build yourself.
- Legal compliance as such (technical controls only).

## Operator responsibilities

Not in the server; rows above count on them. Steps: [`docs/DEPLOY.md`](DEPLOY.md), [`docs/OPERATIONS.md`](OPERATIONS.md).

| Responsibility | Why | Rows |
| -------------- | --- | ---- |
| Terminate TLS at a reverse proxy; expose only the proxy | The server speaks plain HTTP | B1 (credentials in transit) |
| Set `AUTOXIDE_HTTP_CLIENT_IP_HEADER` / `AUTOXIDE_HTTP_TRUSTED_PROXIES` only behind a proxy you control | Otherwise clients choose their address and dodge per-address limits | B1 S, B3 S |
| Set `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_AUTH_TOKEN_SECRET` to random values, kept outside the database and its backups | Without the master key, a database copy opens every sealed secret and the audit chain key | B3, B6 |
| Set `AUTOXIDE_KEY_STORE`, run `autoxide keys init` after creating tenants, back up the key store apart from the database | Tenant keys must not travel with database backups | B6 |
| Set `AUTOXIDE_AUDIT_ANCHOR_DIR` to storage database writers cannot rewrite (another machine, write-once mount) | Without checkpoints a cut-back audit chain goes undetected | B6 |
| Encrypt backups before they leave the machine; restrict the backup location (also the S3 bucket of scheduled backups) | The server does not encrypt backups | B6 |
| Keep database, file store and internal network reachable only by the server; on PostgreSQL point `DATABASE_READ_URL` at a read-only role ([steps](OPERATIONS.md#reads-through-a-read-only-role); SQLite has no roles) | Read-only is enforced in the session, not by the database role | B6 |
| Keep `/metrics` (`AUTOXIDE_HTTP_METRICS`) and `/api/docs` off the internet (`AUTOXIDE_HTTP_METRICS_ADDRESS` on a private interface), CORS a list, rate limits on | Documented misconfigurations | B1 |
| Keep the `AUTOXIDE_*_ALLOW_PRIVATE_NETWORKS` switches (webhooks, mail, OIDC, OAuth) off in production | Each turns the SSRF filter off for its outbound calls | B7 |
| On a shared server set a per-tenant limit (`AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` or the limit `kernel.api_rate_per_minute`); with several servers use `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` | Per-tenant limit off by default; in-memory limits multiply by server count (per-address always per process) | B1 D |
| Protect `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` | It creates an administrator | B9 |
| Review external modules like any dependency; run `cargo autoxide check` on them | No in-process sandbox | B5 |
| Choose messaging providers and sign their data processing agreements | Tenant content leaves the server | B7 |
| Same configuration on every server and a short `AUTOXIDE_TENANCY_CACHE_SECONDS` if suspension must act fast | Caches are per process | B4 |
| Patch OS, container runtime and PostgreSQL; keep logs no longer than needed | Outside the server | — |

## Residual risks without a full control

The **Medium** rows; none High at the time of writing. Maintainers track every item; only classes are named here,
details of open issues are shared privately via [`SECURITY.md`](../.github/SECURITY.md).

| # | Risk | Boundary | Why not Low |
| - | ---- | -------- | ----------- |
| 1 | Audit checkpoints: the anchor schedule is in the database (block, cut back, unblock within the `doctor` window leaves no trace); public key not pinned outside | B6 | Defeats anchoring against such a database writer |
| 2 | No field-level encryption of sensitive personal data; backups not encrypted by the server; scheduled backups in the shared file store | B6 | Protection of a stolen dump or backup rests on operator steps |

## How to use this for the external test

**Set-up.** `AUTOXIDE_TENANCY_MODE=multi`, at least two tenants plus the platform tenant, an organization tree with
unit-scoped staff and membership conditions, both databases. Script set-up and a case matrix (role × tenant ×
organization unit × endpoint) so runs repeat. Point every provider at a local fake or your own sandbox account; test
only your own installation.

**Focus, most value first:**

1. **New since November:** GraphQL (permission parity with REST per field, fan-out within limits, fragments and
   aliases), the OAuth server for MCP clients (consent, PKCE, redirect URIs, dynamic registration, audience binding,
   revocation), offline sync batches (limits, idempotency, permissions per command), outbound webhooks created by
   branch-scoped staff, the structural tenant filter of `tenant.db()` and its escape hatches (`db.sql`, `sweep_all_tenants`).
2. **Not covered before:** passkeys and OIDC end to end in a browser; tenant move, split and merge between databases
   under load; tenants on their own database; uploads at size limits and with HTML / SVG content.
3. **Grant and scope logic (B3):** roles, membership conditions, delegations, support grants and requests, record
   shares, SCIM, API key scope ∩ owner, OAuth grants, step-up, approvals — any path where a principal gets more than
   its creator or holder, or keeps rights after revocation.
4. **Tenant and branch isolation (B4):** hand-written SQL and cross-tenant sweeps; MCP tools against their REST
   endpoints one by one; exports, sandboxes, moves.
5. **Host-based tenant resolution and CORS (B1):** verified domains, `?site=`, domains changing tenants, cache TTLs
   across servers, suspended tenants.
6. **Invariants (B5):** races on both databases in the foundation modules (memberships, roles, idempotency, refresh
   tokens, jobs).
7. **Residual risks:** confirm or refute each Medium row with a concrete case.
8. **Each control in [Controls to verify](#controls-to-verify).**

**Reporting.** Severity by [CVSS v4.0](https://www.first.org/cvss/v4-0/) (Critical, High, Medium, Low), private
channel of [`SECURITY.md`](../.github/SECURITY.md); name the boundary (B1–B9) and STRIDE category.

## Controls to verify

Described by design or documentation, not traced end to end in code:

1. Every module holding personal data registers it for export and deletion; nothing enforces it for new modules (B5).
2. A sandbox copies configuration and products only, for every module (B4).
3. Inbound provider callbacks: each connector's event or transaction id is the provider's own unique id (B7).
4. Text from people stored as plain text: every client-facing field documented as text, not HTML (B1).

## Keeping this document current

Update in the same pull request as a change that adds a boundary, an entry point class (new credential kind, inbound
callback, outbound protocol) or a control listed here.
