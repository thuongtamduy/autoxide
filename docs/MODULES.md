# Modules: what runs, and how to choose

[Tiếng Việt](MODULES.vi.md)

The Autoxide binary contains the core and its foundation modules: accounts and sign-in, the
organization tree, files, mail, notifications, webhooks, audit, idempotent writes and Vietnamese
administrative units. It contains no business module: the modules of your product (orders, bookings,
posts…) are yours to write, in your own repository ([writing a module](guides/writing-a-module.md)).
An installation only runs the modules it needs. One setting chooses them: `AUTOXIDE_MODULES`.

## Three tiers

- **core** — the server does not run without them (sign-in, idempotent writes, and what those
  need). Always on; they cannot be turned off.
- **official** — on by default. Its API has no breaking change within one release line: a change
  that would break clients is made as a new endpoint, and the old one is declared deprecated with
  a removal date. A new release always reads the data of an older one (migrations run on their
  own). Security fixes reach every release line that is under long-term support.
- **experimental** — off by default; turn one on by naming it. It works and is tested on SQLite and
  PostgreSQL like the rest, but its API **may change between releases, breaking changes
  included**; each change is listed in the changelog. The system never deletes its data on its
  own, but moving that data to a new release may need a manual step, described in the upgrade
  notes. An experimental module can be removed if nobody uses it, or become official. No module
  shipped with the core is experimental today; the tier is there for modules of your own.

A module is in one tier as a whole; tiers do not split a module. An official module never depends
on an experimental one.

**Becoming official:** no open items left in the roadmap; real users; an API that did not have
to change over several releases in a row; and, for a connector to an outside provider, a test run
with a real account.

## The modules

`Needs` lists the modules a module cannot start without; they are turned on with it. A module also
*uses* other modules when they are on (for example `organizations` checks the address of a unit with
`address`), and simply offers less when they are off.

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
| `notifications` | official | — | Security and transactional notifications to users by email, SMS, Zalo ZNS, web push, mobile push and an in-app inbox, with templates and preferences. |
<!-- modules:end -->

`GET /api/v1/kernel/modules` lists the modules that run on a server, with `stability` for each.
In the OpenAPI document every operation of an experimental module carries
`"x-stability": "experimental"` (an operation without it belongs to an official module), and
`docs/mcp-tools.json` has `stability` for every tool; both also say so in the description.

## Choosing: `AUTOXIDE_MODULES`

A comma-separated list. Each entry adds to the set; core modules are always in it.

| Entry      | Meaning                                                    |
| ---------- | ---------------------------------------------------------- |
| `core`     | Only the core modules.                                     |
| `official` | Every core and official module. **The default.**           |
| `all`      | Every module, experimental ones included.                  |
| `name`     | That module, and the modules it needs.                     |
| `-name`    | Leave that module out of the set chosen by the other entries. |

Examples:

```sh
# The default, written out.
AUTOXIDE_MODULES=official

# The smallest server: sign-in, idempotent writes, mail, plus file storage.
AUTOXIDE_MODULES=core,files

# Everything official except webhooks and notifications.
AUTOXIDE_MODULES=official,-webhooks,-notifications

# Official modules plus an experimental module of your own binary.
AUTOXIDE_MODULES=official,bookmarks
```

Mistakes are reported at startup, by every command, with what to write instead:

- a name that is not a module lists the valid names;
- `-name` for a module that an enabled module needs names the modules to leave out too (or to
  remove `-name`);
- `-auth` or another core module is refused.

`autoxide doctor` prints the modules that run and those that are turned off (the first line of
`autoxide serve`'s log says the same), and `autoxide config` shows the value in use.
`autoxide modules` lists every module of the program — also modules a binary of your own added —
with its tier, whether it is on, what it depends on and, for a module that is off, whether the
database still holds its data; `autoxide modules --json` prints the same for programs and agents.

Settings of a module that is turned off are not read: a leftover `AUTOXIDE_WEBHOOKS_…` line in
`.env` is ignored. A task in `AUTOXIDE_STARTUP_TASKS` whose module is off is skipped with a warning
in the log; a task name that does not exist in a module that is on is still an error.

## What "turned off" means

A module that is turned off:

- serves no routes: its paths answer `404`;
- is absent from the OpenAPI document served at `/api/v1/openapi.json`, from `/llms.txt` and
  from `GET /api/v1/kernel/modules`;
- offers no MCP tools, resources or prompts;
- runs no jobs and no schedules, and receives no events;
- has no migrations applied: on a new database its tables are never created.

The files `docs/openapi.json` and `docs/mcp-tools.json` in the repository, and the SDKs built from
them, always describe **every** module. `autoxide openapi` and `autoxide mcp-manifest` print that
full contract whatever `AUTOXIDE_MODULES` says. A client can ask a server which modules it runs
through `GET /api/v1/kernel/modules`.

### Data of a module that is turned off

Turning a module off **never deletes anything**. If the database already has its tables, they
stay, `autoxide migrate up` keeps applying the module's new migrations to them, and turning the module
on again continues from there.

While it is off, the module still takes part in personal data and in the tenant lifecycle
("dormant mode") — it serves no routes, MCP tools, events or jobs other than its retention clean-up, but:

- a person's data export (`GET /api/v1/auth/me/export`, subject access requests) includes its part,
  and deleting an account deletes or anonymizes that person's data in it, as when it is on;
- deleting a tenant for good deletes its rows of the tenant (except tables kept by law), a tenant data
  export includes them, and moving, splitting or merging a tenant takes them along (the module's own
  migrations are applied to its tables on both databases first, and only where it already has tables);
- `files` still reads its own configuration while off and opens its storage, so deleting an account
  deletes the stored content too; when the storage cannot be opened, the deletion is retried (nothing is
  reported done while content remains);
- deleting a tenant for good first deletes what a module keeps outside the tenant's database and storage
  (a module declares it with `BeforeTenantErased`); when that cannot be done, the deletion stops before
  deleting anything and the tenant stays suspended, so it can be run again;
- a module may keep its retention clean-up running while off, on its usual schedule and only on databases that
  have its tables: `notifications` deletes recipient addresses and inbox rows past their retention, `mail` bounce
  records, `webhooks` delivery history. What needs the module's business logic stays off.

This is an obligation of personal data protection law (Vietnam: Law 91/2025/QH15, Decree
356/2025/ND-CP), so it does not depend on whether you use the module any more. What it still does not
do while off:

- retention clean-up of its data does not run, except for modules that keep it running (above);
- tenants created in the meantime do not get the module's starting data;
- events other modules publish in the meantime are not delivered to it later.

So that data is not lost by accident:

- A module is never turned off silently while it holds data. When the database holds rows of a
  module that is not selected, `autoxide serve` **refuses to start** and `autoxide doctor` reports
  `modules_turned_off` as failed — with the exact `AUTOXIDE_MODULES=…` line that turns it back on,
  and the line that turns it off on purpose. This happens, for example, after an upgrade that made
  the module experimental. Writing `official` or `core` yourself does not count as turning it
  off: name the module with a minus (`AUTOXIDE_MODULES=official,-webhooks`). Then the server starts,
  the module stays off in dormant mode (above), and the startup log and `doctor` only mention it.
  If `autoxide serve` cannot look (a database error, or the database of a placement cannot be
  reached), it does not start either: name every module that is not selected with a minus to
  start without looking.
- `autoxide copy`, `autoxide backup` (and scheduled backups) and `autoxide restore` carry the tables of
  turned-off modules along wherever the source database has them, so their data is never left out;
  a restore applies those modules' migrations to the new database first.

The check for such data looks at the main database and at the database of every placement.

To remove the data of a module for good, run `autoxide migrate down <module> --steps 1000` — it works
while the module is off (this drops its tables — back up first). `autoxide migrate up` keeps the tables
of a turned-off module up to date where they exist, and never creates them elsewhere. `migrate down` has
no `--all`: it acts on the main database only, so the module's tables in the database of a placement stay
(and `migrate up --all` keeps updating them) until you run it against that database too.

## Upgrading from a release with the business modules

Releases up to December 2026 also shipped business modules (catalog, orders, content, media, plans,
compliance and about twenty more). They were removed from the repository; the last state of their
code stays in the Git history and on the branch `claude/archive-modules-2026-12-09`.

1. Before you update, check `GET /api/v1/kernel/modules` (or `autoxide modules`): if a module that is
   not in the table above runs on your server, the new binary no longer contains it.
2. The new binary serves none of its routes, MCP tools or jobs and applies none of its migrations. It
   does not delete its tables. Back the database up **with the release you run now** (its `autoxide backup`)
   or with the database's own tools before you update: the new binary's `autoxide backup`, and the backup
   `autoxide upgrade` takes first, only copy the tables of the modules it contains. Keep that backup as long
   as the law requires you to keep the data.
3. To keep using such a module, stay on the release you run, or build it as a module of your own from
   the archived code, in your own repository ([writing a module](guides/writing-a-module.md)).

The choice of modules can be changed at any time; turning a module off never deletes anything.

## For module authors

A module declares its tier and what it needs in its `Module` implementation; all three have
defaults, so a module that declares nothing is official, optional and independent:

```rust
fn stability(&self) -> Stability { Stability::Experimental }
fn essential(&self) -> bool { false }
fn depends_on(&self) -> Vec<&'static str> { vec!["mail", "files"] }
```

List in `depends_on` every module whose contract you take with `context.require::<…>()?` in
`start`. Contracts you take with `.ok()` are optional and stay out of it. A test in the binary
starts each module with only the modules it declares, so a missing name fails the gate, not an
installation. See [MODULE_GUIDE.md](MODULE_GUIDE.md) for the rest of the contract.
