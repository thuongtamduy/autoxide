# Autoxide

[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18018/badge)](https://www.bestpractices.dev/projects/18018)

**English** · [Tiếng Việt](README.vi.md)

Open-source backend core in Rust: a multi-tenant kernel plus foundation modules (accounts and permissions,
organizations, files, mail, notifications, webhooks, audit, personal data compliance, Vietnamese administrative units).
One code base on **SQLite and PostgreSQL**; REST with OpenAPI, MCP and GraphQL, usable by AI agents as well as people.
Not tied to any company or industry: the core has no business concepts and no business modules — you write those.
Full list: [`docs/MODULES.md`](docs/MODULES.md).

## Try it in one command

A throw-away demo (SQLite, random secrets, an administrator whose password is printed, reference data). Not for
production; data is gone when the container stops. A release is a git tag: there is no image or binary to download, so
the first build takes 20 minutes to over an hour ([requirements](docs/DEPLOY.md#building-from-source)).

```bash
TAG=v0.7.0   # the newest release: https://github.com/thuongtamduy/autoxide/releases/latest
docker build -t autoxide:local "https://github.com/thuongtamduy/autoxide.git#$TAG"
docker run --rm -it -p 127.0.0.1:8080:8080 autoxide:local demo
```

API reference at <http://127.0.0.1:8080/api/docs>. Without Docker, keeping the data, first requests, CORS:
[`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md).

## Quickstart

A single-server install with Docker Compose (SQLite in a volume). Needs Docker with Compose, `git` and `openssl`.

```bash
TAG=v0.7.0   # the newest release: https://github.com/thuongtamduy/autoxide/releases/latest
git clone --depth 1 --branch "$TAG" https://github.com/thuongtamduy/autoxide.git autoxide && cd autoxide
docker build -t autoxide:local .
# Two secrets in deploy/.env (never commit it)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\nAUTOXIDE_IMAGE=autoxide:local\nCOMPOSE_PROJECT_NAME=autoxide\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > deploy/.env

docker compose -f deploy/compose.quickstart.yml up -d --wait
# Prints the first administrator's email and generated password
docker compose -f deploy/compose.quickstart.yml exec autoxide autoxide initial-password

curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<the password>"}'
```

- First start creates `admin@example.com` with a generated password, written once to
  `/var/lib/autoxide/data/initial-admin-password` (volume `autoxide_data`, readable only by the server's user), never
  to the log. "Does not exist" means an administrator existed already or you set `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`.
  After changing the password: `… exec autoxide autoxide initial-password --remove`.
- To choose them yourself, set `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` and `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` in `deploy/.env`
  before the first start.
- `GET /` answers with name, version and links (JSON; the core is API-only). The reference page `/api/docs` (script
  from a CDN) is off here: add `AUTOXIDE_HTTP_API_DOCS=true` to `deploy/.env` and run `up -d` again.
- Every foundation module runs (all of `modules/` except the sample `notes`); outside services (SMTP, S3, SMS, push)
  send nothing until configured.
- To update: `git fetch --depth 1 origin tag <new tag> && git checkout <new tag>`, then the `docker build` and `up`
  commands again (`upgrade` backs up, then migrates).
- Next: [guides](docs/guides/README.md), an AI agent over [MCP](docs/guides/mcp.md#client-configuration),
  PostgreSQL / several servers / HTTPS in [`docs/DEPLOY.md`](docs/DEPLOY.md).

## Try it with plain Docker

The same with `docker run` and the image built above (about 410 MB image; ready about a second after start). Keep the volume on every
command: database, files and mail live there.

```bash
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=autoxide:local   # the image built above
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

$RUN $IMAGE migrate up                                            # required before serve, and after every update
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin   # prints a password once
$RUN $IMAGE task address.import                                   # reference data now (the worker also imports it); safe to repeat
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # what is missing before going live
```

The administrator signs in and turns on two-step sign-in (authenticator app or passkey) before anything else: the
built-in `admin` role requires it. Steps: [Getting started](docs/GETTING-STARTED.md#your-first-requests).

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
| Changes | [`CHANGELOG.md`](CHANGELOG.md); a release is a tag with its notes: [releases](https://github.com/thuongtamduy/autoxide/releases) |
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
