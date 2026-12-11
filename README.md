# Autoxide

**English** · [Tiếng Việt](README.vi.md)

<<<<<<< HEAD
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
and the tools to write them ([`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md)).
=======
Open-source backend core in Rust: a multi-tenant kernel plus foundation modules (accounts and permissions,
organizations, files, mail, notifications, webhooks, audit, personal data compliance, Vietnamese administrative units).
One code base on **SQLite and PostgreSQL**; REST with OpenAPI, MCP for AI agents, GraphQL. No business modules: you
write those. Full list: [`docs/MODULES.md`](docs/MODULES.md).
>>>>>>> origin/develop

## Try it in one command

A throw-away demo (SQLite, random secrets, an administrator whose password is printed, reference data). Not for
production; data is gone when the container stops.

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
# or a downloaded binary (Linux, macOS, Windows; release page): ./autoxide demo
```

API reference at <http://127.0.0.1:8080/api/docs>. Binaries, keeping the data, first requests, CORS:
[`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md).

## Quickstart

A single-server install with Docker Compose (SQLite in a volume). Needs Docker with Compose and `openssl`.

```bash
mkdir autoxide && cd autoxide
curl -fsSLO https://raw.githubusercontent.com/thuongtamduy/autoxide/main/deploy/compose.quickstart.yml
# Two secrets in .env (never commit it)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > .env

docker compose -f compose.quickstart.yml up -d --wait
# Prints the first administrator's email and generated password
docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password

curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<the password>"}'
```

- First start creates `admin@example.com` with a generated password, written once to
  `/var/lib/autoxide/data/initial-admin-password` (volume `<directory>_data`, readable only by the server's user), never
  to the log. "Does not exist" means an administrator existed already or you set `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`.
  After changing the password: `… exec autoxide autoxide initial-password --remove`.
- To choose them yourself, set `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` and `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` in `.env`
  before the first start.
- `GET /` answers with name, version and links (JSON; the core is API-only). The reference page `/api/docs` (script
  from a CDN) is off here: add `AUTOXIDE_HTTP_API_DOCS=true` to `.env` and run `up -d` again.
- Every foundation module runs (all of `modules/` except the sample `notes`); outside services (SMTP, S3, SMS, push)
  send nothing until configured.
- Next: [guides](docs/guides/README.md), an AI agent over [MCP](docs/guides/mcp.md#6-from-the-quickstart-to-a-working-agent),
  PostgreSQL / several servers / HTTPS in [`docs/DEPLOY.md`](docs/DEPLOY.md).

## Try it with Docker (no build)

The same with plain `docker run` (about 410 MB image; ready about a second after start). Keep the volume on every
command: database, files and mail live there.

```bash
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=ghcr.io/thuongtamduy/autoxide:latest   # or pin a release (X.Y.Z)
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

$RUN $IMAGE migrate up                                            # required before serve, and after every update
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin   # prints a password once
$RUN $IMAGE task address.import                                   # reference data; safe to repeat
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # what is missing before going live
```

Backups, updates and the rules after the first run: [`docs/DEPLOY.md`, section C](docs/DEPLOY.md#c-one-container-with-sqlite).
Without Docker: [section B](docs/DEPLOY.md#b-one-binary-with-sqlite) (SQLite) or
[B+](docs/DEPLOY.md#b-one-binary-with-postgresql-from-scratch) (PostgreSQL); building:
[`docs/DEPLOY.md`](docs/DEPLOY.md#building-from-source).

## Your own module

Needs Rust 1.99+. Creates a repository with the module, a server running it next to the official modules, tests on
SQLite and PostgreSQL, CI and agent rules ([details](docs/GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new)):

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks && cd bookmarks && ./check.sh
```

## Layout

| Path | What |
| --- | --- |
| `crates/kernel` | The foundation every module builds on; knows no module |
| `crates/app` | The `autoxide` binary; the one place modules are registered |
| `crates/testkit` | Test support: an isolated database per test, SQLite or PostgreSQL |
| `crates/cli` | `cargo autoxide new` / `check` for modules in your own repository |
| `modules/<name>` | One crate per module, owning its tables |
| `xtask`, `gate.sh` | Workspace rules (`cargo xtask check`) and the quality gate |

## Documentation

| Topic | Where |
| --- | --- |
| Start, first requests, CORS | [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md) |
| Install, deploy, settings, backups | [`docs/DEPLOY.md`](docs/DEPLOY.md), [`docs/OPERATIONS.md`](docs/OPERATIONS.md), [`docs/RUNBOOK.md`](docs/RUNBOOK.md) |
| Features and modules, `AUTOXIDE_MODULES` | [`docs/MODULES.md`](docs/MODULES.md) |
| Using the API (curl, TypeScript, MCP, GraphQL) | [`docs/guides/`](docs/guides/README.md) |
| Contracts | [`docs/openapi.json`](docs/openapi.json), [`docs/mcp-tools.json`](docs/mcp-tools.json), [`docs/schema.graphql`](docs/schema.graphql) |
| Clients | [`sdk/typescript/`](sdk/typescript/README.md), [`sdk/python/`](sdk/python/README.md) |
| Access, audit, privacy, notifications, addresses | [`ACCESS`](docs/ACCESS.md), [`AUDIT`](docs/AUDIT.md), [`PRIVACY`](docs/PRIVACY.md), [`NOTIFICATIONS`](docs/NOTIFICATIONS.md), [`ADDRESS`](docs/ADDRESS.md) |
| Writing modules | [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md), [`docs/MODULE_ECOSYSTEM.md`](docs/MODULE_ECOSYSTEM.md), sample [`modules/notes`](modules/notes) |
| Stability promises | [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) |
| Security | [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md); report vulnerabilities privately: [`.github/SECURITY.md`](.github/SECURITY.md) |
| Help | [Discussions](https://github.com/thuongtamduy/autoxide/discussions) (community project: no paid support, no guaranteed response time); bugs and features: [issues](https://github.com/thuongtamduy/autoxide/issues/new/choose); include `autoxide doctor` output, version, database, how you run it; never paste secrets |
| Changes | [`CHANGELOG.md`](CHANGELOG.md); images at `ghcr.io/thuongtamduy/autoxide` |
| Contributing | [`AGENTS.md`](AGENTS.md), [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md) (gate, [DCO](docs/DCO) `git commit -s`), [`GOVERNANCE`](.github/GOVERNANCE.md), [`TRADEMARK`](docs/TRADEMARK.md) |
| Internal (Vietnamese) | [`CLAUDE.md`](CLAUDE.md), [`docs/STACK.md`](docs/STACK.md), [`docs/DECISIONS.md`](docs/DECISIONS.md) |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
