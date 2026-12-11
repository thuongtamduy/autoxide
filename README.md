# Autoxide

**English** · [Tiếng Việt](README.vi.md)

Autoxide is an open-source backend core written in Rust: the core and a set of foundation
modules. You write the business modules of your product on top of it. It runs on **both SQLite and
PostgreSQL** from a single code base, exposes a REST API described by OpenAPI, and is designed
to be used by AI agents as well as by people.

It is a foundation for new products. It is not tied to any company or industry:
the core contains no business concepts — those belong to your modules.

**What you get.** A multi-tenant core (tenants, organisation trees, settings per tenant and per unit),
accounts and permissions (passwords, two-step sign-in, passkeys, API keys, OpenID Connect, SCIM), a REST
API with its OpenAPI contract, an MCP endpoint so AI agents work with the same permissions as people, a
GraphQL view of the same API, and a job queue, events, webhooks, files, mail, security and transactional
notifications, audit, personal data compliance (consents, data subject requests, breach register), backup and
restore — plus the official list of Vietnamese administrative units.
There is no business module (no catalog, orders, posts or payments): the core gives you the contracts
and the tools to write them ([`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md),
[`docs/guides/writing-a-module.md`](docs/guides/writing-a-module.md)).

## Try it in one command

Just looking around? `autoxide demo` needs no setup: it creates a folder, a SQLite database, random
secrets and an administrator, loads the reference data (the Vietnamese administrative units), and prints the administrator's password on
screen. The API reference opens at `/api/docs`. Not for production.

```bash
# With Docker (nothing to install or compile):
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
# Or with a downloaded binary (Linux, macOS, Windows: see the release page):
./autoxide demo
```

The demo's data is gone when the container stops (`--rm`, no volume).
[`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md) has the binary downloads, how to keep the
demo data with a volume, your first API requests and the next steps.

## Quickstart

One command, nothing to compile: SQLite in a Docker volume, the tables created, a first
administrator and the reference data loaded. You need
[Docker](https://docs.docker.com/get-docker/) (with Compose) and `openssl`.

```bash
mkdir autoxide && cd autoxide
curl -fsSLO https://raw.githubusercontent.com/thuongtamduy/autoxide/main/deploy/compose.quickstart.yml
# Two secrets, kept in .env next to it (never commit it)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > .env

docker compose -f compose.quickstart.yml up -d --wait
# The administrator's generated password (see below)
docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password
```

**The first administrator's password.** On its first start the server creates the administrator
`admin@example.com` with a generated password. The password never goes to the log (logs are often
collected elsewhere): it is written once to the file `data/initial-admin-password`, which only the
server's user can read. Inside the container that is `/var/lib/autoxide/data/initial-admin-password`,
in the Docker volume `data` (named `<directory>_data` by Compose), so it survives restarts. The
command above prints its two lines: the email, then the password. The log only says where the file
is (`docker compose -f compose.quickstart.yml logs autoxide | grep "first administrator"`). If the command
says the file "does not exist", an administrator existed already (the volume was used before), or you set
`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` yourself. Once you have signed in and changed the password,
delete the file:
`docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password --remove`.

Then call the API: <http://127.0.0.1:8080/> answers with the name, version and links (JSON; there is no web page or sign-in form, the core is API-only). Sign in with the request below. The API reference page
(`/api/docs`, it loads its script from a CDN) is off in the quickstart: add
`AUTOXIDE_HTTP_API_DOCS=true` to `.env` and run `docker compose -f compose.quickstart.yml up -d`
again to turn it on.

```bash
curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<the password from the file>"}'
```

The guides in [`docs/guides/`](docs/guides/README.md) write the same request shorter with
`--json '…'`, which needs curl 7.82 or newer (`curl --version`); with an older curl, write
`-H 'Content-Type: application/json' -d '…'` instead.

To choose them yourself, add `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL=…` and
`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD=…` to `.env` before the first start. Next: connect an AI agent
over MCP ([`docs/guides/mcp.md`](docs/guides/mcp.md#6-from-the-quickstart-to-a-working-agent)). For
PostgreSQL, several servers and HTTPS, see
[`docs/DEPLOY.md`](docs/DEPLOY.md).

### What the quickstart contains

The released image contains the core and every foundation module (all of `modules/` except the
sample `notes`), and the server runs them all by default — see [`docs/MODULES.md`](docs/MODULES.md)
for the tiers and how to leave one out with `AUTOXIDE_MODULES`. `GET /api/v1/kernel/modules` lists
what runs on your server. Each module answers under `/api/v1/<module>`.

| Area | Modules |
| --- | --- |
| Accounts and access | `auth` (sign-in, roles, API keys, two-step sign-in, passkeys), `organizations` (organization units, settings), `audit`, `idempotency` |
| Platform | `files`, `mail`, `notifications` (security and transactional messages), `webhooks`, `address` (Vietnamese administrative units) |
| Compliance | `privacy` (processing purposes and consent records, data subject requests with legal deadlines, breach register) |

Nothing has to be turned on to try them, and a module whose data you never write costs nothing.
Modules that talk to outside services (SMTP, S3, SMS or push providers) send nothing out until you
configure them. Listing the modules needs the `kernel.modules.read` permission (the administrator
has it).

### Changing a record: `If-Match`

Reading one record returns its version in the `ETag` header. Send it back in `If-Match` when you
change the record, so two people never overwrite each other: a stale version gets `412`, and
endpoints that require the header answer `428` without it. (The unit endpoint in the example below takes
the header as optional; an endpoint that requires it says so in its description.)

```bash
# Read an organization unit and keep its ETag header (a quoted number, such as "1763700000000000")
curl -sS -i http://127.0.0.1:8080/api/v1/organizations/units/<id> -H 'Authorization: Bearer <access token>'
# Change it with that ETag
curl -sS -X PATCH http://127.0.0.1:8080/api/v1/organizations/units/<id> \
  -H 'Authorization: Bearer <access token>' -H 'If-Match: <the ETag>' \
  -H 'Content-Type: application/json' -d '{"name":"A new name"}'
```

[`docs/guides/errors.md`](docs/guides/errors.md) shows each answer (`428`, `412`) as a run
example.

## Try it with Docker (no build)

The same as the [Quickstart](#quickstart), step by step with plain `docker run` (works with every
release): nothing to compile, SQLite inside a Docker volume. You need [Docker](https://docs.docker.com/get-docker/) and `openssl`. The
image is about 410 MB on disk and the server is ready about a second after it starts.

```bash
# Two secrets, made up here and kept in a file (use the same ones on every start; never commit it)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=ghcr.io/thuongtamduy/autoxide:latest   # or pin a release from the GitHub Releases page (X.Y.Z)
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

# 1. Create the tables (the server will not start before this, and again after every update)
$RUN $IMAGE migrate up
# 2. The first administrator: a strong password is printed once
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin
# 3. Reference data (the administrative units); safe to run again
$RUN $IMAGE task address.import
# 4. Start the server (it listens inside the container; this publishes it on this machine only)
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # what is still missing before going live
```

Keep `-v autoxide-data:/var/lib/autoxide/data` on every command: the database, uploaded files
and mail live in that volume, and without it they vanish with the container. A backup must go
to a directory you mount, not to a path inside the container (`mkdir backups && sudo chown 10001
backups`, then add `-v "$PWD/backups:/backups"` and run `backup /backups/<name>`). Sign in as
shown in the [Quickstart](#quickstart) (`POST /api/v1/auth/login` on `http://127.0.0.1:8080`). For PostgreSQL,
a reverse proxy with HTTPS, updates and restore, see [`docs/DEPLOY.md`](docs/DEPLOY.md).

**No Docker?** Build the binary and run it by hand (building from the source: [`docs/BUILD-FROM-SOURCE.md`](docs/BUILD-FROM-SOURCE.md)): [`docs/DEPLOY.md`, section B](docs/DEPLOY.md#b-one-binary-with-sqlite)
(SQLite) or [B+](docs/DEPLOY.md#b-one-binary-with-postgresql-from-scratch) (PostgreSQL). The two secrets go in `.env`,
`autoxide migrate up` runs before `autoxide serve`, and `AUTOXIDE_HTTP_ADDRESS` changes the address.

## Your own module

Needs Rust 1.99 or newer (`rustup update stable`).

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks && cd bookmarks && ./check.sh
```

creates the repository of a module — the module, a server that runs it next to the official modules, tests on SQLite
and PostgreSQL, CI, README and rules for AI agents — and `cargo autoxide check` checks it against the rules of the core.
No checkout of Autoxide needed: [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new).

## Project layout

| Path             | What it is                                                              |
| ---------------- | ----------------------------------------------------------------------- |
| `crates/kernel`  | The foundation every module builds on. Knows no module.                 |
| `crates/app`     | The `autoxide` binary: the one place where modules are registered.      |
| `crates/testkit` | Test support: an isolated database per test, on SQLite or PostgreSQL.   |
| `modules/<name>` | One crate per foundation module, each owning its tables (`auth`, `organizations`, `address`, `audit`, `files`, `mail`, `notifications`, `webhooks`, `idempotency`, `privacy`), and the sample module `notes` for module authors. |
| `crates/cli`     | The `cargo autoxide` command: create (`new`) and check (`check`) a module in a repository of your own. |
| `xtask`          | Developer tooling: `cargo xtask check` enforces the workspace boundaries. |
| `gate.sh`        | The quality gate. A change is done only when this is green.             |

Modules own their tables, talk to each other only through published traits, and
never share foreign keys. These rules are checked automatically by the gate.

## Documentation

- [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md) — the demo, your first requests, CORS
- [`docs/BUILD-FROM-SOURCE.md`](docs/BUILD-FROM-SOURCE.md) — building from the source, configuration, tests
- [`docs/FEATURES.md`](docs/FEATURES.md) — what the core contains: accounts, sessions, files, mail, webhooks, the feature list
- [`docs/STACK.md`](docs/STACK.md) — which libraries are used and why
- [`docs/DECISIONS.md`](docs/DECISIONS.md) — the decisions in force, by topic (no history; git keeps it)
- [`CLAUDE.md`](CLAUDE.md) — the rules for contributors, human or AI agent
- [`CHANGELOG.md`](CHANGELOG.md) — what changed in each release; released Docker images
  are at `ghcr.io/thuongtamduy/autoxide`
- [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) — what stays stable from the first stable major version (API, error codes,
  settings, migrations, the Rust API for modules) and what may change
- [`docs/guides/`](docs/guides/README.md) — task-by-task guides to the API, with `curl` and
  TypeScript examples that run as tests: a web or mobile app, signing in, API keys, retries,
  pagination, errors, connecting an AI agent over MCP, querying with GraphQL
- [`sdk/typescript/`](sdk/typescript/README.md) — a typed TypeScript client generated from
  `docs/openapi.json` (building a web app with it: [`docs/guides/web-app.md`](docs/guides/web-app.md)); [`docs/mcp-tools.json`](docs/mcp-tools.json) — the contract of every MCP tool; [`docs/schema.graphql`](docs/schema.graphql) — the GraphQL schema projected from `docs/openapi.json`
- [`sdk/python/`](sdk/python/README.md) — a typed Python client (standard library only) generated from
  `docs/openapi.json`: one method per operation
- [`docs/DEPLOY.md`](docs/DEPLOY.md) — installing and deploying: Docker Compose with
  PostgreSQL or one binary with SQLite, reverse proxy, updates, backups
- [`docs/MODULES.md`](docs/MODULES.md) — the modules shipped with the core, their tiers, and how to choose
  which run (`AUTOXIDE_MODULES`)
- [`docs/ADDRESS.md`](docs/ADDRESS.md) — administrative units and addresses: reading the list,
  importing the official list
- [`docs/AUDIT.md`](docs/AUDIT.md) — the audit log: filters, who sees what, export, tamper checks,
  redaction and retention
- [`docs/PRIVACY.md`](docs/PRIVACY.md) — personal data compliance: purposes and consents, data subject
  requests and their legal deadlines, the breach register
- [`docs/NOTIFICATIONS.md`](docs/NOTIFICATIONS.md) — notifications: security and transactional kinds,
  channels, inbox and preferences, declaring a kind in a module
- [`docs/ACCESS.md`](docs/ACCESS.md) — access control: permissions, roles, API keys and agents, step-up,
  support access and view-as for platform staff, and how a module declares its permissions
- [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md) — how to write the business modules of your product,
  starting from the sample module [`modules/notes`](modules/notes) (not registered by default)

Three documents that steer the project — `docs/STACK.md`, `docs/DECISIONS.md` and `CLAUDE.md` — are written in
Vietnamese, with technical terms kept in English; [`AGENTS.md`](AGENTS.md) is a short English summary of the rules.
User-facing documentation (this README, the installation and usage guides, API descriptions) is written in English
with a Vietnamese translation alongside.

## Contributing

While you work, `./gate.sh --quick` checks a change to one module in under a minute: it runs the tests of
the crates you changed (and of the crates that depend on them) on SQLite only. Before a
change is merged, run the full `./gate.sh`; a change is accepted only when the full gate is
green on both SQLite and PostgreSQL. Never commit secrets — only `.env.example`
belongs in Git, never `.env`. [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md) explains how to set up
your machine, the rules that matter most and how to send a change.

Every commit carries a `Signed-off-by` line ([DCO](docs/DCO), `git commit -s`). Questions: [`.github/SUPPORT.md`](.github/SUPPORT.md). How
decisions are made and how to propose a change: [`.github/GOVERNANCE.md`](.github/GOVERNANCE.md). Building and listing your own module:
[`docs/MODULE_ECOSYSTEM.md`](docs/MODULE_ECOSYSTEM.md). Using the name: [`docs/TRADEMARK.md`](docs/TRADEMARK.md).

## Security

Found a vulnerability? Please do not open a public issue: report it privately as
described in [`.github/SECURITY.md`](.github/SECURITY.md), which also lists the versions that receive
security fixes. [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) describes the trust boundaries of the core,
the controls at each one and what is still open.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
