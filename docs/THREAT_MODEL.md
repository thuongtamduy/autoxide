# Threat model of the core

*Tiếng Việt: [THREAT_MODEL.vi.md](THREAT_MODEL.vi.md)*

> **What this is:** the maintainers' model of what an attacker could aim at in an Autoxide server, which controls
> exist today and what is still open. It was written with AI assistance from the code, as input for a round of
> penetration testing by people outside the project. It is **not** an audit and does not claim that Autoxide is free
> of vulnerabilities. To report a problem, follow [`SECURITY.md`](../SECURITY.md).

- **Date:** 2026-12-04, the `develop` branch of the `0.x` series before `1.0.0-rc.1` (first version 2026-11-26)
- **Updated:** 2026-12-04 — six Medium rows now have controls and are Low: branch-scoped outbound webhooks,
  revocation re-checked by automations, event streams re-checked every 10 s, every write of a sync batch counted,
  keyed and purged limiter tables, `AUTOXIDE_SECRET_KEY` required in production
- **Roadmap item:** step 71, G13 ([`docs/ROADMAP.md`](ROADMAP.md))
- **Builds on:** the [November 2026 review](security/review-2026-11.md) (code review and black-box test) and the
  [November 2026 security and performance test](security/pentest-2026-11/README.md) (29,566 cases on both databases)
- **Method:** [STRIDE](https://learn.microsoft.com/en-us/azure/security/develop/threat-modeling-tool-threats) per
  trust boundary — **S**poofing, **T**ampering, **R**epudiation, **I**nformation disclosure, **D**enial of service,
  **E**levation of privilege

## Contents

1. [How to read this document](#how-to-read-this-document)
2. [Scope and assumptions](#scope-and-assumptions)
3. [Assets](#assets)
4. [Actors](#actors)
5. [Trust boundaries and data flows](#trust-boundaries-and-data-flows)
6. Threats per boundary: [B1 HTTP](#b1-client--http-layer) · [B2 MCP, OAuth, GraphQL](#b2-agent-and-query-protocols-mcp-oauth-graphql)
   · [B3 identity and access](#b3-identity-sessions-and-permissions) · [B4 tenant ↔ tenant](#b4-tenant--tenant-and-branch--branch)
   · [B5 module ↔ kernel](#b5-module--kernel) · [B6 database and storage](#b6-core--database-and-file-storage)
   · [B7 external providers](#b7-core--external-providers) · [B8 AI](#b8-core--ai-providers)
   · [B9 operator](#b9-operator--server)
7. [Out of scope](#out-of-scope) and [Operator responsibilities](#operator-responsibilities)
8. [Residual risks without a full control](#residual-risks-without-a-full-control)
9. [How to use this for the external test](#how-to-use-this-for-the-external-test)
10. [Controls to verify](#controls-to-verify)

## How to read this document

Each boundary has the same parts:

- **Assets** — what an attacker wants at that boundary.
- **Entry points** — where data crosses it.
- **Trust assumptions** — what the design takes for granted. A test that breaks an assumption is a finding.
- **STRIDE table** — threat → existing control → residual risk → level. A control names where it lives: a code path
  (relative to the repository root; `kernel/…` is short for `crates/kernel/src/…`), a topic of
  [`docs/DECISIONS.md`](DECISIONS.md) or a rule of `cargo xtask check`. A control marked **(to verify)** is described
  by the design or the documentation but was not traced end to end in the code for this document; the list is at the
  end, in [Controls to verify](#controls-to-verify).

**Level** is the residual risk once today's controls are counted, not the threat before them:

| Level | Meaning |
| ----- | ------- |
| **High** | A realistic attacker gets data of another tenant, money, or an account, or takes the service down cheaply. None at the time of writing. |
| **Medium** | A real gap: the control is partial, depends on an operator step, or fails under conditions an attacker can bring about. |
| **Low** | The remaining risk needs unusual conditions or a trusted insider, or its impact is small. "None known" rows are Low. |

Findings of the earlier rounds keep their IDs: `H-`, `M-`, `L-`, `I-`, `P-` (review) and `PT-` (test).

## Scope and assumptions

**In scope:** the core as released from this repository — the `autoxide` binary, the kernel (`crates/kernel`), the
host layer (`crates/host`: logs, metrics, traces), the official modules in `modules/` (on by default) and the
experimental ones (off by default, see [`docs/MODULES.md`](MODULES.md)), the CLI, and the deployment files
(`Dockerfile`, `compose*.yml`, `deploy/`).

**Deployment model.** Autoxide is self-hosted: whoever installs it (the **operator**) runs the binary or the container,
chooses the database, the file store and the providers, and sets secrets through configuration. There is no service
run by the project.

**Assumptions** (a test that breaks one is a finding; a setup that does not meet one is an operator issue):

- **The operator is trusted.** Anyone with a shell on the server, its environment, the database or the backups can
  do everything; the controls below protect tenants from each other and from outsiders, not from the operator.
  Someone who can **write to the database is not always the operator**, though: leaked database credentials, a
  compromised replica or an injection elsewhere give that power to an outsider. The tamper-evidence rows (audit and
  ledger chains, sealed secrets) are about that attacker.
- **TLS is terminated** by a reverse proxy or load balancer in front of the server; the server itself speaks HTTP
  ([`docs/DEPLOY.md`](DEPLOY.md), "Put it on the internet"). `AUTOXIDE_HTTP_CLIENT_IP_HEADER` /
  `AUTOXIDE_HTTP_TRUSTED_PROXIES` are set only when such a proxy exists (`kernel/config/http.rs`).
- **The database, the file store (local directory or S3-compatible) and the internal network** are reachable only by
  the server and the operator.
- **Secrets come from configuration.** `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_AUTH_TOKEN_SECRET` are set to random
  values in production; the example values of `.env.example` are refused at startup (H-3;
  `kernel/security/secret.rs`, `modules/auth/src/config.rs`). Settings are declared once and read through
  `ConfigReader` (gate `env-access`); per-tenant secrets go through the settings API and are sealed.
- **Memory safety.** `unsafe_code = "forbid"` for every workspace crate (`Cargo.toml`); release builds keep overflow
  checks (an overflow is a 500, not a wrap — PT-5).
- **Both databases.** Every feature runs on SQLite and PostgreSQL; a control that holds on only one is a finding.

**Modes.** `AUTOXIDE_TENANCY_MODE=single` serves one default tenant and ignores `Host` and the tenant header.
`multi` serves many tenants from one process; this is the mode with the most boundaries and the one to test.

## Assets

| Asset | Where it lives | Why it matters | Boundaries |
| ----- | -------------- | -------------- | ---------- |
| Tenant data | every tenant-level table, keyed by `tenant_id` (and `org_id` for branch data); tenant files under a tenant prefix in the file store | The product promise: a tenant never sees another tenant's data, a branch never sees another branch's | B1, B2, B4, B6 |
| Personal data | accounts (`auth`), customers, orders, bookings, support, conversations, forms, newsletter, compliance (eKYC) | Vietnamese personal data law; export and deletion on request ([`docs/COMPLIANCE.md`](COMPLIANCE.md)) | B3, B4, B6, B8 |
| Secrets and keys | `AUTOXIDE_SECRET_KEY` (master key), `AUTOXIDE_AUTH_TOKEN_SECRET`, sealed per-tenant provider secrets, the key store `AUTOXIDE_KEY_STORE` (tenant keys), `kernel_data_keys` (audit chain keys) | Whoever holds them can forge tokens or open sealed values | B3, B6, B9 |
| Credentials | passwords (Argon2id), TOTP secrets, passkeys, refresh tokens, API keys `axk1_…`, OAuth tokens `axo1_`/`axr1_`, SCIM tokens, one-time tokens (reset, sign-in link, invitation) | Account takeover | B1, B2, B3 |
| Permission model | roles, memberships with conditions, delegations, support grants, record shares, API key scopes, OAuth grants | Elevation of privilege | B3 |
| Audit log | `modules/audit` (keyed hash chain, signed checkpoints outside the database) | Repudiation; evidence after an incident | B3, B6 |
| Money records | `ledger` (append-only entries, hash chain), payments, refunds, stored value; the money itself is held by licensed partners, never by the core | Fraud, mis-settlement | B5, B7 |
| Availability | HTTP server, job queue, outbox, database write connection | Every tenant on a server shares them | B1, B2, B6 |
| Provider and AI budgets | SMS sends, AI tokens, outbound calls paid by the tenant or operator | Cost abuse | B7, B8 |

## Actors

| Actor | Credential | What they are trusted with |
| ----- | ---------- | -------------------------- |
| Anonymous visitor | none | public routes of one tenant (storefront, published content, forms, comments, public search) |
| Customer (buyer) | access token of a customer account | their own records; never staff data |
| Tenant staff | access token, optionally TOTP / passkey; permissions from roles, possibly scoped to an organization unit and to conditions (IP range, time window) | what their permissions allow, inside their tenant and branch |
| Tenant administrator | as staff, holding admin-equivalent permissions | everything in their tenant; **not** other tenants (see [`SECURITY.md`](../SECURITY.md), "What is not a vulnerability") |
| Machine / AI agent | API key `axk1_…` (scope ∩ owner's current rights, optional IP fence, optional record list) | the key's scope; never more than the owner |
| MCP client (OAuth) | OAuth access token `axo1_…` from the built-in authorization server | the grant's permissions ∩ the user's current rights, for one resource (`/mcp`, `/mcp/<module>`, `/api/v1`) |
| SCIM client | SCIM token bound to its creator's rights | provisioning within its creator's reach |
| Platform staff | account of the platform tenant with `kernel.tenants.*` permissions | operating tenants; entering a tenant only by a time-limited support grant |
| Parent tenant | delegation | working in a descendant tenant, at a node, with a role's permissions |
| Provider | per-tenant webhook URL + provider signature | reporting payments, bank credits, shipment status |
| Operator | shell on the server, environment, database, CLI | everything (out of scope) |
| External module author | code compiled into the binary | everything the process can do (see B5) |

## Trust boundaries and data flows

```mermaid
flowchart TB
  subgraph Internet["Untrusted: internet"]
    C["Browsers, apps,<br/>AI agents, SDKs"]
    P["Providers' callbacks<br/>(payment, bank feed, carrier)"]
  end
  RP["Reverse proxy<br/>(TLS, operator's)"]
  subgraph Server["Autoxide process"]
    H["B1 HTTP layer<br/>REST, public routes, SSE / WebSocket,<br/>uploads, offline sync"]
    A["B2 MCP, OAuth server,<br/>GraphQL"]
    K["B3 identity and access<br/>(kernel + auth module)"]
    M["B5 modules<br/>(own tables, traits, events)"]
    J["Jobs, outbox,<br/>event dispatcher"]
  end
  subgraph Data["Operator's infrastructure"]
    DB[("B6 control database +<br/>tenant placements<br/>SQLite / PostgreSQL")]
    FS[("File store:<br/>directory or S3")]
    KS[("Key store,<br/>audit checkpoints")]
  end
  subgraph Out["Third parties chosen by tenant or operator"]
    X["B7 payments, bank, carrier, SMS,<br/>e-invoice, mail, outbound webhooks,<br/>OIDC, web push"]
    AI["B8 AI providers"]
  end
  OP["B9 operator:<br/>CLI, environment"]
  C -->|HTTPS| RP
  P -->|HTTPS| RP
  RP -->|HTTP| H
  RP -->|HTTP| A
  H --> K
  A --> K
  K --> M
  M --> DB
  M --> FS
  J --> DB
  J --> X
  M --> AI
  K --> KS
  OP --> DB
  OP --> KS
  OP -.-> Server
```

B4 (tenant ↔ tenant and branch ↔ branch) is not a line on the picture: it runs through every box, because tenants
share one process and, by default, one database.

| Boundary | From → to | What crosses it |
| -------- | --------- | --------------- |
| B1 | client → HTTP layer | REST requests, public requests, event streams, uploads, offline sync batches |
| B2 | agent / client → MCP, OAuth, GraphQL | JSON-RPC tool calls, OAuth authorization flows, GraphQL queries projected onto REST |
| B3 | caller → identity and permissions | credentials, sessions, keys, grants, step-up, support access |
| B4 | tenant → tenant, branch → branch | tenant resolution, scoped queries, placements, moves, sandboxes, exports |
| B5 | module → kernel, module → module | traits, events, tables, external modules compiled in |
| B6 | core → database and file store | queries, migrations, backups, audit and ledger chains, keys at rest |
| B7 | core ↔ providers | inbound callbacks, outbound calls to addresses chosen by users |
| B8 | core → AI providers | prompts with tenant content, model output |
| B9 | operator → server | CLI commands, environment, key store, telemetry |

---

## B1. Client ↔ HTTP layer

**Assets:** availability of the API; the mapping request → tenant; credentials in transit; tenant data in responses;
browser sessions of tenants' websites.

**Entry points:** every REST route under `/api/v1/` (`docs/openapi.json`: 1,368 operations, 185 of them public);
`/api/v1/openapi.json`, `/api/v1/openapi/{file}`, `/api/docs` (opt-in), `/llms.txt`, `/llms-full.txt`,
`/.well-known/api-catalog`, `/`; `/health/*`; `/metrics` (`AUTOXIDE_HTTP_METRICS`, optionally on its own port with
`AUTOXIDE_HTTP_METRICS_ADDRESS`); `GET /api/v1/kernel/events/stream` (SSE) and `/api/v1/kernel/events/ws`
(WebSocket); uploads through the server or straight to S3; `POST /api/v1/kernel/sync/batch` (offline sync); public
forms with anti-spam; anonymous writes such as `POST /api/v1/analytics/public/events`; self-service tenant sign-up
`POST /api/v1/plans/signups` (+ `/confirm`, off unless `AUTOXIDE_PLANS_SIGNUP` is set); signed-link downloads (form
exports, catalog downloads, media content, public payment pages by token); `GET /api/v1/kernel/domains/allowed`; SCIM
routes (public in OpenAPI, authenticated by SCIM token); inbound provider webhooks (B7); headers
`Host`, `Origin`, `Autoxide-Tenant`, `Authorization`, `Idempotency-Key`, `If-Match`, `traceparent`, the
client-address header.

**Trust assumptions:**

- The tenant of an authenticated request comes **from the credential**, never from `Host` or a header alone
  (`kernel/data/tenancy/request.rs`).
- A `Host` maps to a tenant only when that tenant has **verified** the domain by DNS TXT
  (`kernel/data/tenancy/domains.rs`).
- Public routes only return data the tenant has published; choosing another tenant for a public request (by host,
  header or `?site=`) is allowed and exposes only that tenant's public data.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | Pretend to be another tenant by sending its `Host` or `Autoxide-Tenant` with one's own credential | Credential's tenant compared with header and verified domain → `tenant_mismatch`; only platform staff with `kernel.tenants.operate`, a delegation or a support grant may enter another tenant (`kernel/data/tenancy/request.rs`, `modules/auth/src/delegation.rs`, `modules/auth/src/support/`) | None known; covered on both databases by the 2026-11 test (IDOR, TOKEN groups) | Low |
| S | Claim a domain one does not own | DNS TXT `_autoxide-challenge.<domain>`; daily recheck, 3 misses → `failed`; one `verified` row per domain (partial unique index, P-4); race test with a held DNS answer (`kernel/data/tenancy/domains.rs`) | Up to about three days of stale routing after a domain changes hands | Low |
| S | Spoof the client address to dodge per-address limits | Address read from the configured header only, counted from the trusted proxies (`kernel/http/client.rs`); one IPv4 address or IPv6 /64 as the key (`throttle::address_key`, PT-4, gate `address-key` with multi-line and named-argument patterns) | Carrier-grade NAT puts many people behind one address (shared limits) | Low |
| T | Cross-site requests from a browser page | CORS: allow-list `AUTOXIDE_HTTP_CORS_ORIGINS`, or `https://<verified domain>` of the same tenant only (`kernel/http/cors.rs`); credentials are bearer headers, not cookies | `*` is a documented misconfiguration and logs a warning (L-5) | Low |
| T | Replayed or doubled writes (retries, agents) | `Idempotency-Key` stored per caller and request; other body → 422; in flight → 409 (`kernel/security/idempotency.rs`, `kernel/http/idempotency.rs`, `modules/idempotency`: 24 h, hourly cleanup); optimistic concurrency with `If-Match` | None known | Low |
| T | Injection through query parameters, cursors, sort keys, bodies | Query builder with bound values (`kernel/data/db/`); cursors carry values, the server chooses the column; `ValidJson<T>` + service validation; NUL in URL refused (`kernel/http/mod.rs`); rich text is a ProseMirror JSON allow-list with no HTML stored ([`docs/CONTENT.md`](CONTENT.md)) | 8,061 INPUT cases per database passed (2026-11 test); hand-written SQL: see B6 | Low |
| T | Upload a file that a browser then runs (stored XSS through files) | Uploads streamed under the per-route body limit (`kernel/http/upload.rs`); direct-to-S3 links sign size, type and SHA-256 and the object is re-read on confirm (`kernel/data/upload.rs`); storage keys are generated by the server and carry the tenant prefix `tenants/<id>/`, `..` and absolute paths refused (`kernel/contracts/storage.rs`); `media` detects the real type from magic bytes and markup; files served with `nosniff` and CSP `sandbox` | `files` keeps the type the client declared; an inline HTML or SVG download relies on `nosniff` + CSP `sandbox` only. The platform tenant has an **empty** prefix (`kernel/data/tenancy.rs` `storage_prefix`), so its files share the root with other tenants' `tenants/…` and with scheduled backups under `kernel/backups/`; isolation relies on keys never being chosen by a user (none found) | Low |
| R | A caller denies having made a request | Request id on every response; per-tenant request log with user, API key, actor kind, route template, status, `Idempotency-Key` (`kernel/ops/request_log.rs`); audit chain of every change (B6) | The request log is best effort: rows dropped when its queue is full, successful reads not logged on SQLite tenants by default, 14-day retention; public requests are not logged; an offline sync batch is one row (the audit chain still has each change) | Low |
| I | Error bodies, headers or logs leak internals or secrets | RFC 9457 `Problem` with stable `code`, no stack or SQL text; logs record the route template, never the raw path, query or body (`kernel/http/log.rs`); security headers on every response incl. CSP `default-src 'none'; sandbox` (`kernel/http/security_headers.rs`) | `/metrics` has no authentication; on a public port it is a documented misconfiguration (warning at start; `AUTOXIDE_HTTP_METRICS_ADDRESS` moves it to its own port, which the operator must keep private) | Low |
| I | Learn which records or fields exist without permission | Shared permission gate reads `x-permissions` and answers 403 before body parsing, `If-Match` and lookups (`kernel/http/permission_gate.rs`, PT-13/14) | Endpoints with `x-permissions: []` (any signed-in caller) still validate first | Low |
| I | Read drafts or private data through public routes | Public lists, search, feed, sitemap, taxonomy and slug filter on published state (PT-11 fixed); preview tokens are HMAC-signed and compared in constant time (`modules/content/src/publishing/preview.rs`) | None known | Low |
| D | Large or deep bodies, compression bombs | Body limit per route (`kernel/http/body_limit.rs`); request bodies with `Content-Encoding` are not inflated; JSON depth handled by the parser (2026-11 DOS group) | None known | Low |
| D | Slow or idle connections | Header read timeout 30 s, idle connections closed, `AUTOXIDE_HTTP_MAX_CONNECTIONS` (M-5, L-10; `kernel/http/server.rs`) | Volumetric DoS is out of scope | Low |
| D | Request floods by one client, one key or one tenant | GCRA per client address (`kernel/http/rate_limit.rs`) and per API key; per tenant (`kernel/http/tenant_rate_limit.rs`) **only when** `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` or the plan's `kernel.api_rate_per_minute` sets a level (off by default; platform staff and support access never counted); with several servers, the per-address limit is counted in each process | An offline sync batch counts as one request plus one per write against all three limits (the writes run through a sub-router with the per-address layer, re-authenticate, and pass the module routes' per-tenant layer, like GraphQL fields: `kernel/http/sync.rs`, `kernel/http/inner_call.rs`); a write over a limit answers `429` in its result and is not run. Per-address counting stays per process | Low |
| D | Expensive public search | Concurrency cap per process, per-address limit, time limit (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_*`); inverted index table `content_published_words` on both databases (PT-15 fixed) | None known | Low |
| D | Flood the domain lookup with random `Host` values | The per-`Host` cache was removed; lookups use the verified-domain snapshot shared with CORS (`kernel/data/tenancy/registry.rs`, `verified_domains.rs`) | Above about 100,000 verified domains, a `Host` outside the snapshot queries the database each time | Low |
| D | Proof-of-work and anti-spam cost on public forms | Honeypot, signed form token, single-use nonce, limits by hashed address; ALTCHA work on a blocking thread (`kernel/security/antispam/`) | None known | Low |
| E | Call an endpoint without the right permission | `Principal::require` in every handler (rule 7) plus the shared `x-permissions` gate; 2,691 PERM cases per database passed | None known | Low |
| E | Use the event stream to see other tenants' or branches' events | `StreamHub` filters by tenant, permission and reach (`kernel/event/stream.rs`); limits per user (5), tenant (200) and server; WebSocket checks `Origin` (`kernel.ws_origin_not_allowed`); SSE and WebSocket re-authenticate the caller and rebuild the filter every `AUTOXIDE_EVENTS_RECHECK_SECONDS` (10 s): broken credentials or nothing left to receive close the stream (WebSocket 4401 / 4403), narrower permissions narrow the filter (`kernel/http/stream.rs`, `kernel/http/ws.rs`) | A revocation, a removed role or permission, or a membership condition that stops holding takes effect within one re-check interval (10 s by default), not at once; each re-check authenticates once per open stream (counted against an API key's rate limit) | Low |

## B2. Agent and query protocols: MCP, OAuth, GraphQL

**Assets:** the same data and actions as REST; the permission model; the parity promise "an MCP tool or GraphQL field
never does more than REST with the same permission" (CLAUDE.md rule 8); user consent to MCP clients.

**Entry points:**

- `POST /mcp` and `/mcp/<module>` (Streamable HTTP, JSON-RPC): `tools/list`, `tools/call`, `resources/*`,
  `prompts/*`, tasks, elicitation (`kernel/http/mcp.rs`, `kernel/http/mcp/`). The manifest is `docs/mcp-tools.json`
  (318 tools).
- OAuth 2.1 authorization server for MCP clients (`modules/auth/src/oauth/`, `modules/auth/src/http/oauth.rs`):
  `/api/v1/auth/oauth/authorize|token|revoke|register`, `/.well-known/oauth-*` (`kernel/http/oauth.rs`).
- `POST /api/v1/graphql` (on by default; `kernel/graphql/`, `kernel/http/graphql.rs`).

**Trust assumptions:**

- MCP and GraphQL are authenticated exactly like REST (`Authorization: Bearer` access token, API key or OAuth
  token), in a layer before the protocol code; OAuth tokens are bound to one resource (RFC 8707 audience).
- A tool handler is a thin adapter: it calls the same service function as the REST handler, and passes the
  `Principal` whenever REST limits that permission by scope.
- A GraphQL field has no resolver of its own: it runs the REST handler in-process, through the module router and all
  its gates.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | Call tools without a credential or with a forged one | Same authenticator as REST, 401 before protocol handling (`kernel/http/mcp.rs`, `kernel/data/tenancy/request.rs`); audience check `admit_audience`; 312 MCPAUTH cases per database passed | None known | Low |
| S | DNS rebinding against a local MCP client | `Origin` checked against the same `OriginGrant` as CORS; tenant-domain origins bound to their tenant (`kernel/http/mcp/transport.rs`) | None known | Low |
| S | A malicious MCP client tricks a user into consent, or steals the authorization code | PKCE `S256` required, public clients only, no client secrets; client identified by a metadata document fetched through the SSRF filter (≤ 5 KB, no redirects) or by dynamic registration; consent per grant lists the permissions; token = grant ∩ the user's current rights, re-read on every request (`modules/auth/src/oauth/`) | `client_name` and redirect URIs are chosen by the client: the consent screen (a separate repository) must show the redirect host; passkeys and OAuth flows were not tested end to end in a browser | Low |
| T | A tool writes outside the caller's scope (branch, own records) | Gate `mcp-principal`: a tool whose permission REST checks by scope must use its `Principal` (`crates/cli/src/mcp_principal.rs`); tools call service functions, not tables | The gate is textual: permissions passed through variables and named handler functions are not checked (documented limits in the rule) | Low |
| T | Money or destructive actions from a stale session | Step-up applies to tool calls exactly as to REST (`kernel/security/access/`, `modules/auth/src/step_up.rs`; M-3 for automations) | API keys and agents are not asked for step-up: sensitive agent actions go through approvals (B3) | Low |
| R | Agent actions cannot be attributed | One request-log row per tool call (`mcp:<tool>`, no parameters) with the API key or OAuth client; changes go to the audit chain with actor and key (`kernel/ops/request_log.rs`) | None known | Low |
| I | `tools/list` reveals what the caller may not use | Lists, resources and prompts filtered by permission; a forbidden tool answers like a nonexistent one (`kernel/http/mcp.rs`) | An OAuth token missing a scope the user holds gets `insufficient_scope` (403), which reveals that the tool exists | Low |
| I | List tools return more rows than REST | Same `limit` / `cursor` and `pagination` as REST | 362 MCPIDOR cases per database: nothing of the other tenant returned | Low |
| I | Tool results carry text that steers the calling agent (indirect prompt injection) | User-written text in tool results is wrapped in untrusted-text markers (`kernel/untrusted.rs`) | Depends on the calling agent honouring the markers | Low |
| D | One GraphQL request fans out into many REST calls | No batching; nesting checked before parsing; ≤ 20 root fields, depth ≤ 10, complexity ≤ 1,000 after fragment expansion, body ≤ 64 KiB; per request ≤ 50 REST calls, ≤ 4 at once, ≤ 32 MiB output (`kernel/graphql/limits.rs`, `settings.rs`, `execute.rs`); each inner call re-authenticates (the authentication result is not copied, `kernel/graphql/execute.rs`) and is counted by the per-address, per-key and per-tenant limits (`kernel/http/graphql.rs`) | One 64 KiB request can still cost 50 authentications and handler runs and 32 MiB of output; new code, not yet covered by an outside test | Low |
| D | Mass dynamic client registration | Per-address hourly cap and body limits on `POST /oauth/register` (`modules/auth/src/oauth/mod.rs`) | Registered clients are stored in the platform tenant; the hourly `auth.cleanup` job removes a client never used within 30 days or unused for 90 days (`modules/auth/src/cleanup.rs`) | Low |
| E | A tool or GraphQL field reaches what REST with the same permission cannot | Rule 8; `mcp-principal` gate; L-2 fixed; GraphQL fields re-authenticate and run the REST router with permission gate, tenant limit, approvals and plan checks (`kernel/http/mod.rs`, `kernel/graphql/execute.rs`) | MCP tools are not yet linked to REST `operationId` one by one (P17), so parity is checked by review and tests, not mechanically | Low |

## B3. Identity, sessions and permissions

The authentication module `auth` is a module, but its guarantees are kernel-level for this model, so it is covered
here together with the kernel's access layer (`kernel/security/access/`).

**Assets:** accounts, passwords, second factors, sessions, API keys, OAuth grants, SCIM tokens; the permission
catalog, role assignments and their conditions; delegations and support grants; the organization tree.

**Entry points:** `/api/v1/auth/*` (sign-in, refresh, logout, MFA, passkeys, sign-in links, SMS codes, reset,
invitations, OIDC, SCIM, API keys, roles, delegations, support grants and requests, view-as); `/api/v1/kernel/*`
(settings, shares, approvals); background jobs and automations acting as a user.

**Trust assumptions:**

- A business module checks permissions only through `Principal` (`kernel/security/access/`) and never depends on
  `auth`.
- Jobs and event handlers receive their tenant from the stored row, not from a request.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | Forged access tokens (`alg` confusion, other tenant's `tid`) | Hand-written JWT accepting only `HS256`, signature checked in constant time, per-tenant derived key (`modules/auth/src/token.rs`); token checked against a live session (`modules/auth/src/access.rs`); lifetime 900 s by default | The default tenant signs with `AUTOXIDE_AUTH_TOKEN_SECRET` itself rather than a derived key; 47 TOKEN cases per database passed | Low |
| S | Stolen refresh token | Rotation with families and reuse detection: reuse revokes the family (`modules/auth/src/session/`); only a hash is stored | None known | Low |
| S | Password guessing | Argon2id with OWASP parameters (`modules/auth/src/password.rs`); breached-password check (`modules/auth/src/breached.rs`); throttling per email + address with a wider cap per email, counted in the database (`modules/auth/src/session/throttle.rs`) | The per-email cap lets a stranger lock one account out of password sign-in for a while (targeted lockout) | Low |
| S | Second-factor bypass | TOTP codes single-use per step, recovery codes (`modules/auth/src/mfa/`); roles that require two-step sign-in apply in delegations and support access too (M-4); passkey-only accounts must use the passkey (M-8); passkeys via `webauthn_rp` with single-use ceremonies | Passkeys and OIDC were not tested end to end in a browser | Low |
| S | SMS one-time codes guessed or flooded | Codes live at most 10 minutes; wrong attempts counted durably per number + client block with a shared cap (PT-4, PT-7; NIST SP 800-63B-4) | The shared cap can still lock a number out of SMS sign-in for a while (CGNAT); signed device tokens are after 1.0 | Low |
| S | One-time tokens (reset, verify, sign-in link) reused or moved between tenants | 32 random bytes, SHA-256 stored, purpose- and tenant-scoped, consumed atomically (`kernel/security/tokens.rs`); link tokens carry the tenant (`kernel/data/tenancy/link_token.rs`) | None known | Low |
| S | API keys used from elsewhere or beyond their owner | Key = scope ∩ owner's current rights, optional record list and IP / CIDR fence, hashed with SHA-256 at rest, rotation (`modules/auth/src/api_key/`); keys cannot create keys, SCIM tokens or sign-in providers (P-1, `auth.session_required`); a key lists and revokes only itself; revoking another person's key needs covering its owner's permissions (#572) | None known | Low |
| S | "View as" used to act as another user | View-as tokens are read-only, short-lived, carry the viewer in `act`, have no refresh token and are signed with a separately derived key (`modules/auth/src/view_as.rs`, `token.rs`) | None known | Low |
| T | Grant oneself or others more than one holds | "Only grant what you hold", also to oneself, scope compared everywhere, one 403 code (PT-9, P16); SCIM changes judged by the token creator's rights, SCIM group members wait for approval, a raised account loses its old ways in (PT-1..3) | None known | Low |
| T | Decide on an organization unit that is not in the tenant | `OrgTree::contains` / `ensure_exists` (PT-8); closure table (`kernel/data/tenancy/org_tree.rs`) | Rows created before PT-8 that point at unknown units still show to tenant-wide readers; a clean-up command is open (P17) | Low |
| T | Change configuration at runtime | Settings declared once with `Setting` and read through `ConfigReader` (gate `env-access`); per-tenant secret settings write-only and sealed (`kernel/contracts/provider.rs`, `kernel/data/tenancy/settings.rs`); tenant settings changes are audited | An API key with `kernel.settings.manage` can turn step-up off for the tenant (by design: keys are not asked for step-up) | Low |
| R | Security actions without a trace | Events for sign-in, role changes, grants, delegations, support access, key changes go to the audit chain; support access needs a reason; the tenant sees support grants in its own audit (`modules/auth/src/support/`) | `legal_request` support grants can be withheld from the tenant's audit (`withhold_notice`) until the platform lifts the flag, and stay possible when the tenant set support access to `disabled` — by design for lawful requests | Low |
| I | Personal data in logs and limiter tables | No bodies, tokens, query strings or raw IPs in logs; IPs hashed with a keyed HMAC by /24 or /64 where stored for analytics and audit (`kernel/security/ip_hash.rs`); phone numbers masked in logs; limiter keys (IPv4, IPv6 /64, phone numbers, emails) stored as an HMAC-SHA256 under a per-tenant key derived from the root key (`kernel/security/throttle.rs`) | Counters stored before the change restarted from zero once (accepted). With `AUTOXIDE_SECRET_KEY` unset — allowed only on a development server — the root key is in the database, so a dump can still recompute the keys | Low |
| D | Limiter tables grow without bound | The job worker's hourly clean-up (the same pass that deletes old jobs) runs on every database and deletes, in every `<module>_throttle` table (found in the catalog, turned-off modules included), the rows whose window started more than 25 hours ago and that are not blocked; windows are at most one day (`kernel/security/throttle.rs`); modules may purge sooner (`Throttle::purge`); idempotency rows expire after 24 h | A blocked key keeps its row until the block ends | Low |
| D | Outbox / job poll load | Idle passes cost one `EXISTS` per database; graceful stop between batches (PT-17) | None known | Low |
| T | Jobs or events processed twice or by two workers | Jobs claimed with `SKIP LOCKED` (PostgreSQL) or one atomic statement (SQLite) behind the `Claim` trait (`kernel/job/claim.rs`); events written in the business transaction and claimed with a conditional update (`kernel/event/outbox.rs`, `dispatcher.rs`); subscribers tolerate redelivery | Multi-server CI test is a separate G13 item | Low |
| E | A narrow principal reaches admin actions | Permissions `<module>.<action>`, scopes per organization unit, membership conditions (IP range, time window) checked on every request, `Principal::only` and `bounded_by` for automations (scope snapshot) (`kernel/security/access/bound.rs`) | Paths without a request (jobs, `principal_of`, inviter, SCIM owner) treat conditions as met; support access does not follow conditions | Low |
| E | Automations keep running after the credential that created them is revoked | `auth.access_revoked`, `auth.api_key_revoked` and `auth.oauth_revoked` are never given up on (`kernel/event/deliveries.rs` `NEVER_GIVE_UP`); revocation pauses rules (`modules/automations/src/runner/triggers.rs`); every time a rule's rights are built (run, metric reading, dry run) the runner asks `Authenticator::credential_active` and pauses the rule (`credential_revoked`) when the key or grant was revoked (`modules/automations/src/service/mod.rs`, `runner/mod.rs`) | A credential that merely expired keeps what it set up running, bounded by the rights snapshotted then (a decision, see `docs/DECISIONS.md`) | Low |
| E | Re-sent approved agent commands run wider than approved | Agent commands that need approval are snapshotted at request time | Re-sending an approved command does not compare the agent's current scope with the snapshot (a key widened within 24 h runs "everything I can see" wider) (G4 residual) | Low |
| E | Money or destructive actions with a stolen but old session | Step-up: `destructive` / `money` permissions only within `AUTOXIDE_AUTH_STEP_UP_MINUTES` of a sign-in or `POST /me/reauth`; tenant may require a second factor (`acr`, RFC 9470) (`modules/auth/src/step_up.rs`) | API keys are exempt (approval path instead) | Low |
| E | Platform staff read a tenant without consent | Entering a tenant needs a time-limited support grant with a reason; per tenant `per_request` (default: the tenant approves each request), `standing` or `disabled` (`modules/auth/src/support/policy.rs`); `read` grants keep only `risk = read` permissions | `legal_request` grants (see R row) | Low |

## B4. Tenant ↔ tenant and branch ↔ branch

**Assets:** tenant data and files; which database and file store hold each tenant; placement connection URLs; domain
→ tenant mapping; data residency promises; tenants during a move, split or merge; sandboxes; exports.

**Entry points:** every tenant-level query; `autoxide tenant move|split|merge` and the platform-only REST / MCP
endpoints for placements, moves and relocations (`kernel/data/tenancy/placements*`, `moves*`, `relocate*`;
permissions `kernel.placements.read`, `kernel.tenants.move`, `kernel.tenants.relocate`); domain endpoints of each
tenant; sandboxes (`kernel/data/tenancy/sandbox*`); tenant exports (`kernel/data/tenancy/exports*`); record shares.

**Trust assumptions:**

- Every tenant-level table has `tenant_id`; module code reaches the database only through `tenant.db()`, which adds
  the tenant filter itself (`kernel/data/db.rs`) — also when the tenant has its own database (defence in depth).
- Only accounts of the platform tenant can move, split, merge or erase tenants (`require_platform`); a staff member
  who entered a tenant through support access cannot.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| I | A query forgets the tenant filter | Structural since G2: records are `#[derive(Record)]`, `tenant.db()` filters every read, write, join and subquery on tenant tables and refuses inserts for another tenant (`kernel/data/db.rs`, `kernel/data/db/`); modules may not use `sea-orm` / `sea-query` (gate `wrapped-libraries`); the remaining kernel `TenantScoped` code is under gate `tenant-scope` (`crates/cli/src/tenant_scope.rs`) | Escape hatches: hand-written `db.sql(…)` (about 60 uses in modules; a runtime guard requires `<table>.tenant_id = :tenant` on each table use, documented as secondary), `all_tenants("reason")` sweeps (about 100 uses, each with a reason) and kernel code still on the query builder directly (`throttle.rs`, `tokens.rs`, `transfer`, `backup`); 1,119 REST + 362 MCP cross-tenant cases per database found nothing | Low |
| I | A branch sees another branch's data | `org_id` on unit-level data, scopes per organization unit, `OrgTree` closure table; events of unit-level data carry `org_id` (P16) | Modules that filter with `Principal::grants()` themselves must also consider record fences (`has_record_fence`); module tests built with `Outbox::standalone` do not check `org_id` | Low |
| I | Record shares leak to the wrong person | Shares cannot grant what the sharer lacks; key-scoped records fenced on every path that does not consider shares (`kernel/security/access/share.rs`) | Offline sync ignores shares (closed, not exposed); deleting a unit does not clean shares to it | Low |
| I | A branch-scoped person receives every branch's events through an outbound webhook | `webhooks.manage` is scoped and an endpoint belongs to a unit (`org_id`): creating or changing one needs `webhooks.manage` and each event's stream permission at that unit (the whole tenant for an endpoint of the whole tenant); a unit's endpoint has an owner with a snapshot of their rights, and for every event the fan-out delivers only events naming a unit inside the branch, while the owner (current rights within the snapshot) holds `webhooks.manage` and the stream permission there; a lost account, permission or revoked credential pauses the endpoint (event `webhooks.endpoint_paused`); for an endpoint of the whole tenant, changing its address or events or turning it on again also needs the stream permission of every event it receives, and the API key / OAuth grant that created or pointed it being revoked pauses it; lists and deliveries are filtered by scope (`modules/webhooks/src/scope.rs`, `delivery.rs`, `service.rs`) | Endpoints of the whole tenant have no owner and keep receiving every branch's events after their creator (signed in with a session) leaves (tenant configuration, by design); endpoints made before this release become endpoints of the whole tenant — administrators should review them (upgrade notes); an event declaring no stream permission needs only `webhooks.manage` at that unit; a delivery queued before the owner lost access is still sent during its retries (about two hours) | Low |
| S | A tenant administrator triggers a move or relocation | `require_platform` + `kernel.tenants.move` / `relocate` (`kernel/data/tenancy/moves/http.rs`, `relocate/http.rs`) | None known | Low |
| T | Data lost or duplicated during a move | Dry run by default; preflight checks (schema version, running moves); copy as a job through state phases; tables copied by `tenant_id` with typed columns (`kernel/data/tenancy/moves/`, `kernel/data/transfer/`) | Moves under load and the dedicated-database placement were not covered by the 2026-11 test | Low |
| T | A split or merge breaks references | Each module declares a relocation policy per table (`Manifest::relocation`, `kernel/data/tenancy/relocate/policy.rs`); the binary's test blocks undeclared tables | Covers modules in this repository only | Low |
| I | Placement credentials disclosed | Connection URLs and own-storage settings sealed, bound to the placement id (`kernel/data/tenancy/registry.rs`) | None known | Low |
| I | Data leaves the agreed country | Per-tenant residency; moves to a placement in another or unknown country are refused (`kernel/data/tenancy/residency.rs`) | The country of a placement is declared by the operator, not measured | Low |
| I | A sandbox copies personal data | A sandbox copies configuration and, if asked, up to `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS` products (at most 1,000), stays on the source tenant's placement and expires (`kernel/data/tenancy/sandbox.rs`, `sandbox/service.rs`) | Completeness of "configuration and products only" per module **(to verify)** | Low |
| T | Sandbox records pushed back into the real tenant bypass checks | Promotion needs `kernel.sandboxes.manage` (`kernel/data/tenancy/sandbox/promote.rs`); each module's adapter writes through its own service, which re-validates (e.g. `modules/content/src/sandbox.rs`) | That every adapter re-checks permissions and invariants **(to verify)** | Low |
| S | A real tenant receives a sandbox's fake partner result (payment paid, eKYC verified) | Every partner contract is wrapped by the kernel (`kernel/data/tenancy/sandbox/partners.rs`); the wrapper decides by the tenant in the tenant registry, never by the shape of a reference | None known | Low |
| I | Tenant export leaks secrets or other tenants' data | Export omits the job queue, outbox and secret columns; download needs a signed-in request or a 24-hour signed link; platform staff only through a valid support grant (`kernel/data/tenancy/exports.rs`) | Every sealed value (`sealed:` marker) is written as `null` whatever its column is called; one-way hashes are still left out **by column name** (`_hash`, `_token`, `secret`, `sealed`, `password` in `kernel/data/transfer.rs`), so a hash column named otherwise is exported | Low |
| D | Too many open pools | At most `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` pools, least recently used dropped (`kernel/data/tenancy/registry.rs`) | None known | Low |
| D | Cache staleness after suspension or domain removal | Invalidation at once on the server that changed it; others within `AUTOXIDE_TENANCY_CACHE_SECONDS` | Suspension and domain removal take up to one TTL on other servers | Low |
| E | A tenant reaches another tenant's database or control-plane tables | The registry opens a placement only for the tenant found from the credential, header or verified domain; no tenant-supplied connection strings; control-plane tables (tenants, domains, placements, moves) live in the control database, reached only through platform-only services (`kernel/data/tenancy/admin.rs`) | None known | Low |

## B5. Module ↔ kernel

**Assets:** each module's tables and invariants (stock, money, publication state); the contracts between modules
(traits in `api`, events); the public Rust API used by modules outside the repository.

**Entry points:** a module's routes, tools, event subscriptions, jobs; `context.require::<dyn Trait>()`;
`Autoxide::new().module(…)` for external modules (`crates/app/src/lib.rs`).

**Trust assumptions:**

- Modules in this repository follow the boundary rules, enforced by `cargo xtask check`: a module exposes only
  `pub mod api` and `pub fn module(…)`, does not import another module's internals, does not query the database in
  handlers, does not read the environment. The same source rules run on a module in another repository with `cargo
  autoxide check` (`crates/cli/src/check.rs`) — when its author runs it.
- A module owns its tables (`<module>_…`), with no foreign key across modules and no join into another module's
  tables (rules 1 and 4); the testkit checks this from the schema.
- **External modules are trusted code.** They are compiled into the same process, with the same database
  connections and keys.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | A module pretends to be another to publish events or provide a trait | Event names carry the module prefix and are declared through `Manifest::events`; traits are registered once at start (`kernel/module/registry/`) | Inside one process this is a code-review matter, not a runtime boundary | Low |
| T | A module writes another module's tables | Table-name prefix per module, the ownership test of the testkit, boundary rules of `cargo xtask check` | Not enforced for external modules unless their author runs `cargo autoxide check` | Low |
| T | Business invariants broken by races (overselling, double use of a coupon, double settlement) | Atomic bounded updates and conditional claims (review "Money"; M-2); concurrency tests on both databases | Very large prices or weights saturate instead of being refused in some paths (`catalog`, `promotions`; after 1.0) | Low |
| T | Event payloads trusted blindly by a subscriber | Subscribers re-read state from their own tables or the publisher's trait; must tolerate redelivery | None known | Low |
| R | Changes made through a module are not traceable | `audit` subscribes to every event and appends to a keyed hash chain (`modules/audit/`) | None known | Low |
| I | Personal data left behind after an account is deleted or exported partially | Modules register their personal data for export and deletion (`PersonalData`, M-7; `kernel/module/contribute.rs`); `privacy.user_deleted` is never given up on | Each new module must register; no gate checks it **(to verify)** | Low |
| D | A turned-off module still reachable | A module turned off serves no routes, tools, jobs or events (`kernel/module/`, [`docs/MODULES.md`](MODULES.md)) | None known | Low |
| E | Experimental modules weaken the core | Off by default; an official module never depends on an experimental one ([`docs/MODULES.md`](MODULES.md)) | Experimental modules got the same automated tests but less review | Low |
| E | An external module bypasses the kernel's checks | None at runtime: Rust has no in-process sandbox. The [module guide](MODULE_GUIDE.md) asks authors to use `Principal`, `tenant.db()` and the `api` contracts | Installers must review external modules like any dependency | Low (operator's choice) |

## B6. Core ↔ database and file storage

**Assets:** all data at rest; schema integrity; backups; the migration history; the audit and ledger chains; keys
and sealed secrets at rest.

**Entry points:** the server's connections (read pool and write connection per database); the file store (local
directory or S3-compatible); `autoxide migrate`, `backup`, `restore`, `copy`, `secrets reseal`, `keys *` (CLI, B9);
scheduled backups to the file store; the tenant export job.

**Trust assumptions:**

- Only the operator can reach database files, credentials, the file store and backups.
- Every feature runs on SQLite and PostgreSQL.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| T | A request writes through the read connection | Read handles are read-only on both databases (SQLite `read_only`, PostgreSQL `BEGIN READ ONLY`); the `db.sql` guard refuses statements that change the session, the transaction or temporary tables (`kernel/data/db/sql/session.rs`) | The guard reads text; the real boundary would be a read-only database role on PostgreSQL (an operator step today) and SQLite `mode=ro` can still write the temp schema | Low |
| T | SQL injection through hand-written statements | `db.sql` with named, bound parameters (`kernel/data/db/sql.rs`); raw SQL only where measured, with a reason in [`docs/DECISIONS.md`](DECISIONS.md); `cargo xtask check` counts the uses | The parameter renderer also replaces `:name` inside string literals (wrong query, not injection) | Low |
| T | Two processes migrate at once | Migration lock: PostgreSQL advisory lock, operating-system file lock for SQLite (`kernel/data/migration/lock.rs`); released migrations are never edited | None known | Low |
| T | Undetected edits to audit rows | Hash chain; every new row and every chain head is an HMAC under a per-tenant chain key in `kernel_data_keys`, wrapped with the installation key from `AUTOXIDE_SECRET_KEY` (`modules/audit/src/chain.rs`, `kernel/security/keys/`); signed Ed25519 checkpoints every 15 minutes outside the database when `AUTOXIDE_AUDIT_ANCHOR_DIR` is set (`modules/audit/src/anchor.rs`); `autoxide doctor` and `autoxide task audit.verify_anchors` compare | Without checkpoints (off by default) a writer of the database can put back an older signed head and drop the entries after it, or restore an older consistent copy. With them: **the `audit.anchor` schedule lives in the same database, so a writer can block the job, cut the chain back to the last checkpoint and unblock it without a trace** if the block lasts less than the 45 minutes after which `doctor` reports entries without a checkpoint (24 hours while a tenant moves; no signed heartbeat yet); the public key is inside the checkpoint, so outsiders cannot pin it; with `AUTOXIDE_SECRET_KEY` unset (development servers only: it is required in production), whoever reads the database can compute the chain key (`doctor` warns) | Medium |
| T | Ledger entries edited outside the module | Append-only entries, reversals instead of edits, hash chain sealed every 10 s (`modules/ledger/src/chain.rs`) | **The ledger chain is plain SHA-256, without a key and without checkpoints outside: a writer of the database who is not the operator (see Scope) can edit entries and recompute the chain undetected** | Medium |
| T | A sealed secret swapped in the database | AES-256-GCM bound to purpose, tenant and row (`kernel/security/seal.rs`) | A value without the `sealed:` prefix is refused; placement URLs (`kernel/data/tenancy/registry.rs`) still accept a plaintext URL written by hand into the control-plane table | Low |
| R | Operator actions on the database are not recorded | Out of scope (operator is trusted) | — | Low |
| I | Secrets at rest readable from a database dump | TOTP secrets, webhook secrets, provider keys and placement URLs sealed (`kernel/security/seal.rs`), rotation with `autoxide secrets reseal`; tenant keys in a key store outside the database (`AUTOXIDE_KEY_STORE`, `kernel/security/keys/`); erasing a tenant destroys its key | `AUTOXIDE_SECRET_KEY` is required in production (an `https://` public URL) and in `multi` mode: the server refuses to start without it (`kernel/ops/builtin.rs`). A development server may run without it, the master key then in the database and its backups (`doctor` warns) | Low |
| I | Personal data read from a dump or a stolen backup | Backup directory `0700` (`kernel/data/backup.rs`); passwords hashed; secrets sealed | **Field-level encryption of sensitive personal data is not implemented** (the key hierarchy exists; the field codec is after 1.0); **the server does not encrypt backups**, and scheduled backups go to the shared file store under the prefix `kernel/backups/` (`kernel/data/backup/scheduled.rs`; possibly S3) where `0700` does not apply; encrypting before off-site copy is an operator step ([`docs/DEPLOY.md`](DEPLOY.md), "Encrypted off-site backups") | Medium |
| I | `autoxide copy` mixes data into a used database | Target must be new, one transaction, same schema version (`kernel/data/transfer/`) | None known | Low |
| D | SQLite write contention | One write connection, writes queue in the application; no `busy` error under 1,024 connections (2026-11 test) | Capacity per database is documented in [`docs/CAPACITY.md`](CAPACITY.md) | Low |
| D | Unbounded lists or deep offsets | Keyset pagination only (`Find::page`, no `OFFSET`), index per sorted column; gate `api-unpaged-list` | Older lists still waiting in `xtask/api-shape-allow.txt` | Low |

## B7. Core ↔ external providers

**Assets:** money flows (payments, refunds, bank credits — the core never holds buyers' money); shipment state; tax
invoices; per-tenant provider credentials; outbound webhook secrets; the server's network position (SSRF).

**Entry points:**

- **Inbound:** `/api/v1/ledger/webhooks/{provider}/{hook}`, `/api/v1/ledger/bank-feeds/{provider}/{hook}`,
  `/api/v1/shipping/webhooks/{carrier_code}/{hook}/{token}`, and the older forms without `{hook}`
  (`/ledger/webhooks/{provider}`, `/ledger/bank-feeds/{provider}`, `/shipping/webhooks/{carrier_code}/{token}`);
  `POST /api/v1/compliance/kyc/callbacks/{provider}`; `POST /api/v1/plans/store/notifications/{store}` (App Store /
  Google Play, verified by a `StorePurchases` implementation — only a test fake ships); `POST
  /api/v1/conversations/voice/webhooks/{provider}/{line_token}` (experimental); MoMo IPN, SePay bank feed, GHN status
  callbacks (`modules/momo`, `modules/sepay`, `modules/ghn`). Bodies arrive as `RawBody` under the route's body limit
  (`kernel/http/raw_body.rs`).
- **Outbound:** payment, carrier, SMS (`modules/esms`), e-invoice (`modules/einvoice_sepay`), mail (`modules/mail`,
  tenant SMTP), outbound webhooks (`modules/webhooks`, Standard Webhooks signatures), OIDC discovery, OAuth client
  metadata documents, web push (`WebPushSender` contract).
- **Addresses chosen by users:** webhook targets, OIDC issuers, SMTP hosts, push subscription endpoints, OAuth client
  ids, payment and KYC `return_url`.

**Trust assumptions:**

- Every provider account belongs to a tenant and is configured by that tenant; the server never falls back to
  another tenant's account (`kernel/contracts/provider.rs`).
- The five provider connectors in this repository are **experimental**: written from public documentation, not yet
  run against the live services (header of each connector's `lib.rs`).

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | Forged payment, bank, carrier or KYC callbacks | Tenant found first from an unguessable per-tenant identifier in the URL, then the provider signature is checked with that tenant's secret, in constant time (`kernel/contracts/provider.rs`, `modules/momo/src/gateway.rs`, `modules/sepay/src/feed.rs`) | The older routes without `{hook}` take the tenant from `Host` or `Autoxide-Tenant` (`modules/ledger/src/http_payments.rs`); the signature is still checked with that tenant's secret. The KYC callback is verified with the server's provider credential, not a per-tenant secret, and stored in the tenant named by `Host` or header (`modules/compliance/src/kyc.rs`); the job re-asks the provider about the session and looks the attempt up by its globally unique reference inside that tenant only, so a replay into another tenant matches nothing there (checked 05/12). Real provider signatures were not tested (fakes only) | Low |
| S | A callback from one seller's carrier account updates another seller's shipment | Updates only match shipments booked through the receiving carrier account (H-1, `modules/shipping/src/webhooks.rs`) | None known | Low |
| T | Replayed callbacks | Stored before processing with a unique key and processed by a job: payments by (tenant, provider, provider event id) (`modules/ledger/src/payments.rs`), bank credits by (tenant, provider, transaction id) (`modules/ledger/src/bank.rs`), shipments by `event_key` and the status transition table (`modules/shipping/src/webhooks.rs`) | Signatures do not bind a time, so an old callback with a new event id would be accepted if the provider ever signed one; per-connector review of each provider's id **(to verify)** | Low |
| T | Amount, currency or account mismatch settles a payment | Amount and currency checked against the stored payment; bank credit must reach the payment's bank account (M-1); reconciliation item claimed before settlement (M-2); refunds bounded by amount captured (L-6); refund provider must match (I-1) | Foreign-currency payment after reconciliation goes to dead letter without an operator guide (P17) | Low |
| R | Disputes about what a provider said | Raw callbacks kept in the gateway event tables; provider calls logged without secrets, with metrics; ledger entries append-only | Ledger chain is unkeyed (B6) | Low |
| I | Provider secrets leak | Secret settings sealed per tenant and row, write-only through the settings API (`kernel/contracts/provider.rs`) | None known | Low |
| I | Open redirect after payment or identity check | Payment and KYC `return_url` must be `https://` on a verified domain of the tenant or a listed origin (P-5, L-11; `kernel/data/tenancy/return_url.rs`, `ledger.return_url_not_allowed`, `compliance.return_url_not_allowed`) | None known: a refused `return_url` stops the checkout with 422 before any order is created (`orders.return_url_not_allowed` / `orders.return_url_invalid`) | Low |
| I | SSRF: the server calls internal addresses | Shared filter `kernel/security/net.rs`: non-public IPs refused at save; names resolved through `PublicOnly` at connect time (DNS rebinding), redirects off, system proxy ignored (L-4); used by outbound webhooks, mail transport, OIDC, OAuth client metadata, providers; non-HTTP protocols resolve once and connect to that IP | 65 SSRF cases per database: nothing reached the local listener | Low |
| I | Web push to internal addresses | Push subscriptions accept public hosts only; the `WebPushSender` contract requires public-IP connections (PT-10, `kernel/contracts/push.rs`) | No real web push sender ships in this repository | Low |
| D | Outbound calls hang or return huge bodies | `http_client` with timeout and no redirects; response bodies capped by `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` (I-2); webhook bodies capped per route | None known | Low |
| D | SMS cost abuse (each SMS paid by the shop) | Per-number, per-client-block and per-hour limits (P-2, PT-4) | None known | Low |
| E | Provider calls inside a write transaction lock the database | Rule: no network call inside a write transaction (CLAUDE.md "Luật dữ liệu") | Enforced by review, not by a gate | Low |
| E | Outbound webhooks leak events the receiver's owner may not see | Creating a webhook requires the event's stream permission at the endpoint's unit; a unit's endpoint receives only that branch's events while its owner may see them; payloads signed (`modules/webhooks/src/signature.rs`) | See B4 | Low |

## B8. Core ↔ AI providers

**Assets:** tenant content sent to a model; the operator's or tenant's model budget; integrity of what gets
published; the instructions given to the model.

**Entry points:** features that call `TextModel` or `Embedder` (`kernel/contracts/ai.rs`, published by `modules/ai`):
SEO and alt-text suggestions (`media`, `content`), translations, product drafts from text or images (`catalog`),
support reply drafts (`modules/support/src/ai.rs`), review summaries (`modules/orders/src/reviews.rs`), conversation
drafts, plain-language list filters (`kernel/ops/filter_parse.rs`), search by meaning. AI agents as API clients are
covered by B1–B3.

**Trust assumptions:**

- AI is off until the operator configures a provider ([`docs/AI.md`](AI.md)).
- Model output is untrusted data: it must match a JSON Schema and only becomes a **suggestion or draft**; a person
  (or an agent with the publish permission) decides.
- Rules for the model are in `instructions`; user data is only in `input`.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | Content an attacker controls (a review, a ticket, a product text) tells the model to do something else (prompt injection) | Instructions and input separated; output must match a JSON Schema (`ai.output_invalid`); the model has no tools and no credentials; results are drafts only; a parsed list filter is validated against the filter schema and never runs a command | Injection can still bias a draft; the human reviewer is the control. AI-generated entries carry `ai_generated` and publication records `ai_reviewed` ([`docs/AI.md`](AI.md)) | Low |
| T | A draft overwrites a human edit | Translation saves only if nobody changed the target since the request (`content.translation_conflict`) | None known | Low |
| T | Model output carries unsafe markup or links | A draft becomes content only when saved through the normal API, which validates it like human input (rich text is a ProseMirror JSON allow-list, `javascript:` links refused); translation keeps links, images and ids from the original | Plain-text drafts (support replies, summaries) are stored as text: a client that renders them as HTML must escape them **(to verify per feature)** | Low |
| R | Who published AI-generated text | `ai_reviewed` with person and time on publication; audit chain | None known | Low |
| I | Sending personal or private data to a provider | Documented list of what is sent; private images only with `AUTOXIDE_MEDIA_AI_SEND_PRIVATE=true`; support history sent without email and phone; prompts, content and keys never logged ([`docs/AI.md`](AI.md)) | The provider is chosen by the operator; data processing agreements are theirs | Low |
| D | Budget exhaustion | Daily token limit per tenant from its plan (`ai.daily_tokens`) or `AUTOXIDE_AI_DAILY_TOKEN_LIMIT`, counted in the database across servers (`modules/ai/src/usage.rs`); per-key rate limits | The check happens before a call and the usage is recorded after it, so concurrent calls can overshoot the daily limit by a few calls | Low |
| E | An AI agent publishes or deletes beyond its role | `_own` permissions limit an agent key to entries created with the same key; no archive / delete without the permission (`content.write_own`, `content.publish_own`) | None known | Low |

## B9. Operator ↔ server

**Assets:** the environment and secrets; the key store; the CLI's power over every tenant; logs, metrics and traces.

**Entry points:** the `autoxide` CLI (`docs/cli.json`): `serve`, `migrate`, `backup`, `restore`, `copy`, `upgrade`,
`rollback`, `doctor`, `healthcheck`, `config`, `task`, `demo`, `ai check`, `secrets reseal`, `keys
init|status|rotate-kek`, `tenant *` (create, provision, move, split, merge, suspend, read-only, purge-copy…),
`placement add|storage|check|country|list`, `user create|invite|reset-mfa|remove-passkeys`, `initial-password`, `jobs
failed|retry`; environment variables, including `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` /
`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` (creates an administrator at start); OTLP export and log drain
(`crates/host`).

The operator is trusted, so this boundary is about **mistakes** and about **what leaves the server** through telemetry.

| STRIDE | Threat | Existing control | Residual risk | Level |
| ------ | ------ | ---------------- | ------------- | ----- |
| S | A weak or example secret in production | Example values refused at start; minimum length (`kernel/security/secret.rs`); `autoxide doctor` reports configuration problems | `AUTOXIDE_SECRET_KEY` may still be unset (see B6) | Low |
| T | A CLI command hits the wrong tenant or database | Dry run by default for moves; preflight checks; `copy` refuses a used target; migrations locked | None known | Low |
| T | Two key operations at once corrupt the key store | Key files written without overwrite, fingerprints recorded (`kernel/security/keys/`) | `keys rotate-kek` running while a tenant is erased can write back the destroyed key file (do not run them together) | Low |
| R | Operator recovery actions not visible to the tenant | `user reset-mfa` and `remove-passkeys` go through the services as the system actor and emit events (`modules/auth/src/recovery.rs`) | Operator actions straight on the database are not recorded (trusted) | Low |
| I | Telemetry leaks tenant data | Spans carry the route template and tenant id, not the raw path; metric labels are a small fixed set (method, route, status); phone numbers masked in logs (`crates/host/`, `kernel/http/log.rs`) | A client's `traceparent` only becomes a link of the request span; with `AUTOXIDE_OTEL_TRUST_TRACEPARENT=true` (for a server behind the operator's own gateway) it becomes the parent | Low |
| D | Background work stops unnoticed | `autoxide doctor` checks the database, migrations, the master key, keys, the audit chain and its checkpoints, backup age; `autoxide jobs failed` and `retry`; metrics and alerts ([`docs/DEPLOY.md`](DEPLOY.md), "Monitoring") | None known | Low |

---

## Out of scope

- The operator: anyone with a shell, the environment, the database, the file store or the backups. Misconfigurations
  that [`SECURITY.md`](../SECURITY.md) lists (CORS `*`, public `/metrics`, rate limits at `0`, client-address header
  without a proxy, unset secrets).
- Volumetric denial of service; cheap single-request amplification **is** in scope.
- Administrators doing what administrators may do inside their own tenant.
- User interfaces and SDK consumers (separate repositories), the reverse proxy, TLS configuration, the operating
  system, the container runtime, DNS of tenants' domains.
- Real provider accounts (payments, bank, SMS, carrier, e-invoice, identity) and AI providers; their own security.
- External modules compiled into the binary by an installer.
- Supply chain beyond what `cargo deny`, `gitleaks`, pinned actions and signed releases cover
  ([`docs/VERIFYING.md`](VERIFYING.md)).
- Legal compliance as such (see [`docs/COMPLIANCE.md`](COMPLIANCE.md)); this model covers its technical controls only.

## Operator responsibilities

These controls are not in the server; several rows above count on them. [`docs/DEPLOY.md`](DEPLOY.md) has the steps.

| Responsibility | Why | Rows that rely on it |
| -------------- | --- | -------------------- |
| Terminate TLS at a reverse proxy; expose only the proxy | The server speaks plain HTTP | B1 (credentials in transit) |
| Set `AUTOXIDE_HTTP_CLIENT_IP_HEADER` / `AUTOXIDE_HTTP_TRUSTED_PROXIES` only behind a proxy you control | Otherwise any client chooses its address and dodges per-address limits | B1 S, B3 S |
| Set `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_AUTH_TOKEN_SECRET` to random values, outside the database and its backups | With the master key unset, a database copy opens every sealed secret and the audit chain key | B3, B6 |
| Set `AUTOXIDE_KEY_STORE`, run `autoxide keys init` after creating tenants, back up the key store apart from the database | Tenant keys must not travel with database backups | B6 |
| Set `AUTOXIDE_AUDIT_ANCHOR_DIR` to storage that database writers cannot rewrite (another machine, write-once mount) | Without checkpoints, a cut-back audit chain is not detected | B6 |
| Encrypt backups before they leave the machine; restrict the backup location (also the S3 bucket of scheduled backups) | The server does not encrypt backups | B6 |
| Keep the database, the file store and the internal network reachable only by the server; on PostgreSQL, point `DATABASE_READ_URL` at a role that can only read (no step in DEPLOY yet; SQLite has no roles) | Read-only connections are enforced in the session, not by the database role | B6 |
| Keep `/metrics` (`AUTOXIDE_HTTP_METRICS`) and `/api/docs` off the internet (`AUTOXIDE_HTTP_METRICS_ADDRESS` on a private interface), keep CORS a list, keep rate limits on | Documented misconfigurations | B1 |
| Keep the `AUTOXIDE_*_ALLOW_PRIVATE_NETWORKS` switches (webhooks, mail, OIDC, OAuth) off in production | Each one turns the SSRF filter off for its outbound calls | B7 |
| Set a per-tenant limit (`AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` or per plan) on a shared server; with several servers use `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` | The per-tenant limit is off by default; in-memory limits multiply by the number of servers (the per-address limit is always per process) | B1 D |
| Leave self-service sign-up (`AUTOXIDE_PLANS_SIGNUP`) off unless you sell to the public; protect `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` | Anonymous visitors create tenants; the bootstrap password creates an administrator | B1, B9 |
| Review external modules like any dependency; run `cargo autoxide check` on them | There is no in-process sandbox | B5 |
| Choose AI and messaging providers and sign their data processing agreements | Tenant content leaves the server | B7, B8 |
| Run several servers with the same configuration and a short `AUTOXIDE_TENANCY_CACHE_SECONDS` if suspension must take effect fast | Caches are per process | B4 |
| Keep the operating system, container runtime and PostgreSQL patched; keep logs no longer than needed | Outside the server | — |

## Residual risks without a full control

Rows above with level **Medium**. None is High at the time of writing. Status of every item lives in
[`docs/ROADMAP.md`](ROADMAP.md); only classes are named here — details of an open issue are shared privately, through
the channel in [`SECURITY.md`](../SECURITY.md).

| # | Risk | Boundary | Why not Low |
| - | ---- | -------- | ----------- |
| 1 | Ledger hash chain has no key and no checkpoint outside the database | B6 | Money records can be rewritten by a database writer who is not the operator (leaked credentials, injection) without detection |
| 2 | Audit checkpoints: the anchor schedule lives in the database (block, cut back, unblock within the `doctor` window leaves no trace); the public key is not pinned outside | B6 | Defeats the point of anchoring against such a database writer |
| 3 | No field-level encryption of sensitive personal data; backups not encrypted by the server, scheduled backups in the shared file store | B6 | Protection of a stolen dump or backup rests on operator steps |

## How to use this for the external test

**Set-up.** Use `AUTOXIDE_TENANCY_MODE=multi`, at least two tenants plus the platform tenant, an organization tree
with unit-scoped staff and membership conditions, and both databases. The scripts of the November 2026 round
([`docs/security/pentest-2026-11/scripts/`](security/pentest-2026-11/scripts/)) build such a set-up and a case
matrix; reuse them as a baseline rather than repeating the generated groups. Point every provider at a local fake or a
sandbox account you own; test only your own installation.

**Suggested focus, most value first:**

1. **New surfaces since the November round:** GraphQL (permission parity with REST field by field, fan-out within the
   limits, fragments and aliases), the OAuth authorization server for MCP clients (consent, PKCE, redirect URIs,
   dynamic registration, audience binding, revocation), offline sync batches (limits, idempotency, permissions per
   command), outbound webhooks created by branch-scoped staff, self-service tenant sign-up when turned on, the
   structural tenant filter of `tenant.db()` and its escape hatches (`db.sql`, `all_tenants`).
2. **What the earlier rounds did not cover:** passkeys and OIDC end to end in a browser; payment, bank-feed and carrier
   callbacks with real provider signatures (sandbox accounts); tenant move, split and merge between databases under
   load; tenants on their own database; file and media uploads at their size limits and with HTML / SVG content; `ai`
   with a real model.
3. **Grant and scope logic (B3):** roles, membership conditions, delegations, support grants and requests, record
   shares, SCIM, API key scope ∩ owner, OAuth grants, automations' `run_as`, step-up, approvals — any path where a
   principal ends up with more than its creator or holder, or keeps rights after revocation.
4. **Tenant and branch isolation (B4):** hand-written SQL and cross-tenant sweeps; MCP tools against their REST
   endpoints one by one; exports, sandboxes and moves.
5. **Host-based tenant resolution and CORS (B1):** verified domains, `?site=`, domain changes between tenants, cache
   TTLs across several servers, suspended tenants, WebSocket `Origin`.
6. **Money paths (B5, B7):** currency and amount checks across every payment, refund, POS, stored-value and promotion
   path; races on both databases; callback replay.
7. **Residual risks above:** confirm or refute each Medium row with a concrete case.
8. **Each control marked (to verify)** below.

**Reporting.** Use the severity scale of the [November 2026 review](security/review-2026-11.md#severity) and the
private channel in [`SECURITY.md`](../SECURITY.md). Name the boundary (B1–B9) and STRIDE category from this document.

## Controls to verify

Controls described by the design or documentation but not traced end to end in the code for this document:

1. Every module that holds personal data registers it for export and deletion; nothing enforces it for new modules
   (B5).
2. A sandbox copies configuration and products only, for every module; every sandbox promotion adapter re-checks
   permissions and invariants (B4).
3. Inbound provider callbacks: that each connector's event or transaction id is the provider's own unique id (B7).
4. AI drafts stored as plain text: that every client-facing field is documented as text, not HTML (B8).

## Keeping this document current

Update this file in the same pull request as a change that adds a boundary, an entry point class (a new kind of
credential, a new inbound callback, a new outbound protocol) or a control listed here, and keep the Vietnamese
version in step.
