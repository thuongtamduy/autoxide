# Features and modules

The one list of what Autoxide contains. Endpoints, fields and permissions: the OpenAPI document
(`/api/v1/openapi.json`, [`openapi.json`](openapi.json)); settings: [`config.json`](config.json) and
[`OPERATIONS.md`](OPERATIONS.md#settings-worth-knowing).

## Core

The kernel, always present. No business concepts: catalog, orders, posts, payments, e-invoices… belong to modules of
your own ([writing a module](MODULE_GUIDE.md)), which declare such
contracts themselves. The core keeps the general ones (mail, SMS, push, file storage) and calls no AI provider.

| Area | What | Details |
| --- | --- | --- |
| Data | SQLite and PostgreSQL from one code base; migrations per module; copy between the two (`autoxide copy`) | [`DEPLOY.md`](DEPLOY.md) |
| Tenancy | Tenants, settings per tenant and per unit, placements (a tenant on its own database), split and merge, custom domains, limits and feature flags | [`OPERATIONS.md`](OPERATIONS.md#settings-and-state-of-each-tenant), [limits](guides/limits.md), [feature flags](guides/feature-flags.md) |
| API | REST under `/api/v1` with OpenAPI, one envelope, keyset pagination, `ETag` / `If-Match`, `Idempotency-Key`, errors as RFC 9457 with stable `code` (English or Vietnamese by `Accept-Language`), rate limits | [guides](guides/README.md), [errors](guides/errors.md), [`error-codes.md`](error-codes.md) |
| Agents | MCP endpoint at `/mcp` (tools, resources, prompts, OAuth sign-in), `/llms.txt`; GraphQL at `/api/v1/graphql` projected from the REST API; real-time events (SSE) | [MCP](guides/mcp.md), [GraphQL](guides/graphql.md), [events](guides/realtime-events.md) |
| Background | Job queue and schedules in the database (no Redis), retries with backoff, failed jobs kept (`autoxide jobs`); events through an outbox; API and worker processes (`AUTOXIDE_PROCESS_ROLE`) | [`RUNBOOK.md`](RUNBOOK.md) |
| Operations | Health checks, logs, metrics, OTLP traces, `autoxide doctor`, backup and restore (scheduled, encrypted, point-in-time), `autoxide upgrade` | [`DEPLOY.md`](DEPLOY.md), [`OPERATIONS.md`](OPERATIONS.md), [`RUNBOOK.md`](RUNBOOK.md) |
| Tools | Sandbox tenants, bulk import (CSV, Excel), bulk export (CSV), trash (soft delete) | [sandbox](guides/sandbox.md), [import](guides/bulk-import.md), [export](guides/bulk-export.md), [trash](guides/trash.md) |

## Modules

`Needs`: modules a module cannot start without; enabling it enables them. A module also *uses* others when they are on
(`auth` reads the tree of `organizations`) and offers less when they are off.

<!-- modules:begin -->
| Module | Tier | Needs | What it does |
| --- | --- | --- | --- |
| `mail` | core | — | Outgoing mail for every module, queued and retried, over SMTP or to files in development. |
| `auth` | core | `mail` | User accounts, sign-in with passwords, passkeys and TOTP, access and refresh tokens, API keys, roles and permissions. |
| `idempotency` | core | — | Storage of `Idempotency-Key` results, so retried writes run once. |
| `files` | official | — | File storage for every module, on disk or on S3-compatible storage. |
| `address` | official | — | Administrative units of Vietnam (provinces and communes after the 2025 merger) and address checks, shared by every tenant. |
| `organizations` | official | — | The organization tree inside each tenant (head office, regions, stores, sellers…), its unit types, life cycle and settings. |
| `audit` | official | — | Append-only audit log: who changed what, on which record, when, before and after. |
| `webhooks` | official | — | Signed webhooks (Standard Webhooks) that send module events to other systems, with retries and delivery history. |
| `notifications` | official | — | Security and transactional notifications to users by email, SMS, web push, mobile push and an in-app inbox, with templates and preferences. |
| `privacy` | official | — | Personal data compliance: processing purposes and consent records, data subject requests with legal deadlines, and a register of personal data breaches. |
<!-- modules:end -->

The sample module `notes` (in `modules/notes`) is a teaching example for module authors, not a product module: it is
not in the `autoxide` binary, so `AUTOXIDE_MODULES` cannot turn it on there. To try it, build from source
([`DEPLOY.md`](DEPLOY.md#building-from-source)) with `autoxide_notes::module()` added to `all()` in
`crates/app/src/modules.rs` and `autoxide-notes` moved to `[dependencies]` in `crates/app/Cargo.toml`. Its manifest
declares no tier, so in such a build `autoxide modules` lists it as `official` and `AUTOXIDE_MODULES=official` runs it;
only a module that sets `.stability(Stability::Experimental)` needs to be named.

| Module | More |
| --- | --- |
| `auth` | Passwords (Argon2id), TOTP and recovery codes, passkeys, sessions, sign-in links, staff and end users, API keys, OpenID Connect, SCIM, account export and deletion: [`ACCESS.md`](ACCESS.md), [sign-in](guides/authentication.md), [API keys](guides/api-keys.md), [OIDC](guides/oidc.md), [SCIM](guides/scim.md) |
| `organizations` | Unit tree, permissions scoped to a unit or branch, inherited settings: [`ORGANIZATIONS.md`](ORGANIZATIONS.md), [`ACCESS.md`](ACCESS.md), [`OPERATIONS.md`](OPERATIONS.md#accounts-of-a-tenant) |
| `files` | Three-step uploads to disk, S3 or R2, real-type checks, virus scanning: [files](guides/files.md) |
| `mail` | SMTP or `.eml` files in `data/mail`, bounces, suppression list: [mail](guides/mail.md) |
| `webhooks` | Retries, delivery history, secret rotation, private networks refused by default: [webhooks](guides/webhooks.md) |
| `audit` | [`AUDIT.md`](AUDIT.md) |
| `notifications` | [`NOTIFICATIONS.md`](NOTIFICATIONS.md) |
| `privacy` | [`PRIVACY.md`](PRIVACY.md) |
| `address` | [`ADDRESS.md`](ADDRESS.md) |
| `idempotency` | Safe retries with the `Idempotency-Key` header: [below](#idempotency), [retries](guides/web-app.md#saving-errors-retries) |

### Idempotency

**A signed-in `POST` without `Idempotency-Key` is refused: `400 idempotency_key_required`** (OpenAPI marks the header
`required` on those operations). Send `Idempotency-Key: <random UUID>` with every `POST`, a new one per new request and
the same one when you retry it. On `PUT`, `PATCH` and `DELETE` the header is optional but recommended (a retry after a
lost answer then runs once). Public endpoints (sign-in, SCIM, OAuth, webhooks) do not need it, and nothing is required
when the `idempotency` module is off. The TypeScript SDK adds a key to every `POST` that has none (and only to `POST`:
pass `idempotencyKey` on the others); to retry with the **same** key you must pass your own. The first request runs; sending the same key again with the same request returns the stored response with
`Idempotent-Replayed: true` and runs nothing. A key is scoped to the tenant, the caller and the API key. The key may also be
sent quoted, as the Structured Field string of the IETF draft (`Idempotency-Key: "abc"`): `"abc"` and `abc` are the same key.

| Situation | Answer |
| --- | --- |
| Same key, same request, already finished | The stored response, `Idempotent-Replayed: true` |
| Same key, first request still running | `409 idempotency_key_in_progress`, `Retry-After: 1`: retry shortly |
| Same key, different method, path, query, body or `If-Match` | `422 idempotency_key_reused`: use a new key per request |
| Same key reused by an upload (body too large to compare) | `409 idempotency_key_used_streamed`: check the earlier result or use a new key |
| Key empty or over 255 characters | `400 idempotency_key_invalid` |

Why a `4xx` is replayed too: the same input would fail the same way, so the stored answer is the truth and a retry
cannot double-run anything; fix the cause and send a new key. Temporary failures (`5xx`, `429`, `408`, a used-up quota or a read-only tenant) are **not** stored, so retrying with the same key runs the command.

Retention: a stored response (body included, so it may hold personal data) is kept one day from the first request, then
an hourly job removes it. After an account is deleted its stored responses disappear within that day. Listed in the
retention register as `idempotency.records`. Metrics: `idempotency_requests_total{outcome}` (`started`, `replayed`,
`in_progress`, `key_reused`, `streamed_conflict`) and `idempotency_records_removed_total` (rows removed by the cleanup job).

`GET /api/v1/kernel/modules` (permission `kernel.modules.read`) lists the modules a server runs, with `stability`.
Experimental operations carry `"x-stability": "experimental"` in OpenAPI; `docs/mcp-tools.json` has `stability` per tool.

## Tiers

| Tier | Default | Promise |
| --- | --- | --- |
| core | always on; cannot be turned off | as official |
| official | on | No breaking API change within a release line (a breaking change is a new endpoint; the old one is deprecated with a removal date). A new release reads an older one's data (migrations run on their own). Security fixes reach every release line under long-term support. |
| experimental | off; on when named | Tested on SQLite and PostgreSQL like the rest, but the API **may break between releases** (each change in the changelog). Its data is never deleted by the system, but moving it to a new release may need a manual step (in the upgrade notes). May be removed if unused, or become official. |

- A module is in one tier as a whole. An official module never depends on an experimental one.
- No module shipped with the core is experimental; the tier is for modules of your own.
- **Becoming official:** no open work items; real users; an API unchanged over several releases in a row; for a
  connector to an outside provider, a test run with a real account.

## Choosing: `AUTOXIDE_MODULES`

Comma-separated; each entry adds to the set; core modules are always in it.

| Entry | Meaning |
| --- | --- |
| `core` | Only the core modules. |
| `official` | Every core and official module. **The default.** |
| `all` | Every module, experimental ones included. |
| `name` | That module, and the modules it needs. |
| `-name` | Leave that module out of the set chosen by the other entries. |

```sh
AUTOXIDE_MODULES=official                              # the default
AUTOXIDE_MODULES=core,files                            # smallest server plus file storage
AUTOXIDE_MODULES=official,-webhooks,-notifications
AUTOXIDE_MODULES=official,bookmarks                    # plus an experimental module of your own binary
```

- Every command reports mistakes at startup with the fix: an unknown name lists the valid ones; `-name` for a module an
  enabled module needs names what else to leave out; `-auth` (or any core module) is refused.
- `autoxide doctor` and the first line of `autoxide serve`'s log show what runs and what is off; `autoxide config` shows
  the value; `autoxide modules [--json]` lists every module of the program with tier, state, dependencies and, when off,
  whether the database still holds its data.
- Settings of a module that is off are not read. A task in `AUTOXIDE_STARTUP_TASKS` whose module is off is skipped with a
  warning; an unknown task of a module that is on is an error.

## A module that is turned off

- serves no routes (`404`), MCP tools, resources or prompts;
- is absent from `/api/v1/openapi.json`, `/llms.txt` and `GET /api/v1/kernel/modules`;
- runs no jobs or schedules and receives no events;
- has no migrations applied on a database without its tables.

`docs/openapi.json`, `docs/mcp-tools.json`, the SDKs, `autoxide openapi` and `autoxide mcp-manifest` always describe
**every** module, whatever `AUTOXIDE_MODULES` says.

### Its data

Turning a module off **never deletes anything**. Existing tables stay, `autoxide migrate up` keeps applying its new
migrations to them, and turning it on again continues from there.

Dormant mode — personal data protection law (Vietnam: Law 91/2025/QH15, Decree 356/2025/ND-CP) applies whether or not
the module is used, so while off it still:

- includes its part in a person's data export (`GET /api/v1/auth/me/export`, subject access requests) and deletes or
  anonymizes that person's data when an account is deleted;
- on tenant erasure deletes the tenant's rows (except tables kept by law); includes them in a tenant export; moves them
  with a tenant on move, split or merge (its migrations are applied to its tables on both databases first, only where it
  already has tables);
- `files` reads its configuration and opens its storage, so deleting an account deletes stored content; if the storage
  cannot be opened the deletion is retried (nothing is reported done while content remains);
- before tenant erasure, deletes what it keeps outside the tenant's database and storage (`BeforeTenantErased`); if that
  fails, erasure stops before deleting anything and the tenant stays suspended, so it can run again;
- may keep its retention clean-up on its usual schedule, only on databases with its tables: `notifications` (recipient
  addresses, inbox rows), `mail` (bounce records), `webhooks` (delivery history).

While off it does not: run other retention clean-up; give tenants created meanwhile its starting data; receive events
published meanwhile later. A module may instead run a job for each tenant that had events meanwhile, once it is on again
([module guide](MODULE_GUIDE.md#events-missed-while-the-module-was-off)).

Safeguards:

- When the database (main or any placement) holds rows of a module that is not selected, `autoxide serve` **refuses to
  start** and `autoxide doctor` fails `modules_turned_off`, printing the `AUTOXIDE_MODULES=…` line that turns it back on
  and the one that turns it off on purpose (e.g. after an upgrade made the module experimental). `official` or `core`
  does not count as turning it off: name it with a minus (`official,-webhooks`); then the server starts and the module is
  dormant. If `serve` cannot look (database error, unreachable placement), it does not start either: name every
  unselected module with a minus to start without looking.
- `autoxide copy`, `backup` (scheduled too) and `restore` carry turned-off modules' tables wherever the source has them; a
  restore applies their migrations first.
- To remove a module's data for good: `autoxide migrate down <module> --steps 1000` (drops its tables; back up first;
  works while off). It acts on the main database only (no `--all`): placement databases keep the tables, and
  `migrate up --all` keeps updating them, until you run it there too.

## For module authors

Tier and dependencies are declared on the module's `Manifest`; by default a module is official, optional and
independent:

```rust
Manifest::new("bookmarks", …)
    .stability(Stability::Experimental)   // default: official
    .essential()                          // the core cannot run without it (core tier)
    .depends_on(["mail", "files"])
```

List in `depends_on` every module whose trait you take with `context.require::<…>()?` in `start` (or whose events you
subscribe to); `.require::<…>().ok()` is optional and stays out. A test in the binary starts each module with only what it
declares, so a missing name fails the gate, not an installation. Rest of the contract:
[`MODULE_GUIDE.md`](MODULE_GUIDE.md).
