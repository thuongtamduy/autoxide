# Build and run from source

English · [Tiếng Việt](BUILD-FROM-SOURCE.vi.md)

To only run Autoxide, use the demo or the released image ([`GETTING-STARTED.md`](GETTING-STARTED.md), [README](../README.md)). This page is for working on the code or building your own binary.

## Requirements

These are only needed to build from source (to run a released image, see the [README](../README.md#try-it-with-docker-no-build)).

- [Rust](https://rustup.rs) — `rustup` installs the exact toolchain pinned in
  `rust-toolchain.toml` the first time you run `cargo`
- A C compiler (SQLite and libwebp are compiled from source and bundled into the binary;
  on Debian or Ubuntu: `sudo apt install build-essential`)
- To run the full quality gate: [Docker](https://docs.docker.com/get-docker/) and
  [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny)
  (`cargo install cargo-deny --locked`)

**Building takes a while.** The first build (`cargo build --release`, or `docker build`) compiles
several hundred crates: count on roughly 20 minutes to well over an hour, depending on the number
of CPU cores and the memory (at least 4 GB of RAM, 8 GB is comfortable; raise Docker Desktop's
memory limit if a build is killed). Later builds reuse what was compiled. To run Autoxide rather
than change it, use the released image above: nothing to compile.

**Behind a company proxy.** `cargo` and `rustup` read `HTTPS_PROXY` (and `HTTP_PROXY`, `NO_PROXY`)
from the environment. `docker build` does not pass your shell's variables into the build: give them
as build arguments, which Docker knows already and does not keep in the image —

```bash
docker build --build-arg HTTPS_PROXY=http://proxy.example.com:3128   --build-arg HTTP_PROXY=http://proxy.example.com:3128 --build-arg NO_PROXY=localhost,127.0.0.1   -t autoxide .
```

— or set them once under `proxies` in `~/.docker/config.json`, which Docker passes to every build,
`docker compose build` included. A proxy that inspects HTTPS with its own certificate makes the
downloads fail with certificate errors inside the build; use the released image then.

## Build and run

```bash
git clone https://github.com/thuongtamduy/autoxide.git autoxide
cd autoxide

# Build and run the command-line interface
cargo run -p autoxide -- --help

# Run the tests on SQLite (no setup needed)
cargo test --workspace

# Run the full quality gate: format, lints, boundary checks, dependency audit,
# tests on SQLite, tests on PostgreSQL (started in a throwaway Docker container)
./gate.sh
```

If you are going to commit, enable the Git hooks once. They scan staged changes
for secrets (when [`gitleaks`](https://github.com/gitleaks/gitleaks) is installed)
and check formatting:

```bash
git config core.hooksPath .githooks
```

## Configuration

Every setting has a working default, so a fresh clone runs without any
configuration. Settings are read from environment variables and from a `.env`
file in the current directory; environment variables win.

```bash
# Check the configuration and show every setting with its current value
cargo run -p autoxide -- config

# Start your own configuration from the documented defaults
cp .env.example .env
```

The database schema is managed by migrations, one set per module. They are never
applied automatically — run them once per deployment:

```bash
cargo run -p autoxide -- migrate status          # what is applied, what is pending
cargo run -p autoxide -- migrate up              # apply everything that is pending
cargo run -p autoxide -- migrate down <module>   # revert the newest migration of one module
```

Create the first administrator. A strong password is generated and printed once;
to choose your own, pipe it in and add `--password-stdin`:

```bash
cargo run -p autoxide -- user create --email you@example.com --name "Your Name" --admin
```

Import the reference data the server ships with. No step changes your own
data, and running one again changes nothing:

```bash
# The Vietnamese administrative units (provinces, communes), used to check addresses.
# Nothing imports it for you: run it once per installation, and again when an update
# ships a newer list (`doctor` says so). See docs/ADDRESS.md.
cargo run -p autoxide -- task address.import

# The tax data pack (rates, withholding rules). A running server imports it by itself
# within an hour; run this to have it at once. See docs/TAX.md.
cargo run -p autoxide -- task tax.import_pack

# The legal limits on promotions (Vietnam). Without them promotions cannot be turned on
# (`doctor` warns). See docs/PROMOTIONS.md.
cargo run -p autoxide -- task promotions.load_legal_data
```

Check the installation. `doctor` goes through the configuration, the database,
the migrations, the signing keys, file storage, the SMTP server, the administrator
account and the imported reference data, and says how to fix each problem (`--json` for scripts and AI agents; it exits with
status 1 when a check failed):

```bash
cargo run -p autoxide -- doctor
```

Modules can add maintenance tasks; `autoxide task` lists them with their arguments
(`cargo run -p autoxide -- task`).

Then start the server. It refuses to start while a migration is pending, and
stops gracefully on Ctrl-C or `SIGTERM` (requests in progress get
`AUTOXIDE_HTTP_SHUTDOWN_SECONDS` to finish; behind a load balancer, see
[updating without dropping requests](DEPLOY.md#updating-without-dropping-requests)):

```bash
cargo run -p autoxide -- serve
```

By default it listens on `127.0.0.1:8080`: check it with
`curl http://127.0.0.1:8080/health/ready`. Logs go to standard error. Sign in and
look at your account:

```bash
curl -s http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email": "you@example.com", "password": "<the password>"}'
curl -s http://127.0.0.1:8080/api/v1/auth/me -H 'Authorization: Bearer <access_token>'
```

The API contract is an OpenAPI document generated from the code. It is committed
as [`docs/openapi.json`](openapi.json), printed by `autoxide openapi`, and
served by the running server at `/api/v1/openapi.json`. Its description lists the
conventions every endpoint follows (response envelope, RFC 9457 errors with a
stable `code`, cursor pagination, request ids).

AI agents reach the same functions as tools through the
[Model Context Protocol](https://modelcontextprotocol.io) at `/mcp` (Streamable
HTTP), authenticated like the API — an API key is the usual choice. An agent sees and
calls only the tools its permissions allow; each tool runs the same code as the
matching REST endpoint, so writes land in the audit log. For example, with Claude Code:

```bash
claude mcp add --transport http autoxide http://127.0.0.1:8080/mcp --header "Authorization: Bearer <api key>"
```

[`docs/guides/mcp.md`](guides/mcp.md) walks through it: a key with the least
permissions, other MCP clients, every tool with the permission it needs, and the limits.

Back up everything — the data of every module and every stored file — into a
directory, and restore it into a new, empty database (with any file storage) later. The
database is read in one consistent snapshot, so the server may keep running:

```bash
cargo run -p autoxide -- backup backups/2026-11-11
cargo run -p autoxide -- restore backups/2026-11-11
```

Restore only backups you made yourself: a backup is the whole content of the server.

To move to PostgreSQL later (or bring data back to SQLite), stop the server and copy
everything into a new, empty database; it gets every migration first:

```bash
printf '%s' 'postgres://user:password@host:5432/autoxide' | cargo run -p autoxide -- copy --to-stdin
```

[`.env.example`](../.env.example) lists every setting with its description and
default. It is generated from the code, so it cannot go out of date. An invalid
configuration is reported in full — every problem at once, each saying what to
fix — and the command exits with status 2. Secrets are never printed.

For production, set `AUTOXIDE_AUTH_TOKEN_SECRET` (the key that signs access tokens)
to a long random value, the same on every server:

```bash
openssl rand -base64 48
```

Without it the server makes up a key at startup and logs a warning: fine for trying
Autoxide out, but signed-in clients must refresh their access token after every
restart.

### Running the tests against your own PostgreSQL

Tests pick their database from `TEST_DATABASE_URL`. Unset means SQLite. To use
PostgreSQL (19 recommended; 16 and 18 supported), point it at any database on a server where the user may
`CREATE DATABASE` — every test creates its own empty database and drops it
afterwards:

```bash
TEST_DATABASE_URL=postgres://user:password@localhost:5432/postgres cargo test --workspace
```

`./gate.sh` does this for you with Docker. To make the gate use an existing
server instead, set `GATE_POSTGRES_URL` to the same kind of URL.

Tests that build the whole application copy a template database that already has
every migration applied, instead of migrating each empty database again. The
templates live in the system temporary directory (`autoxide-templates/`) and, on
PostgreSQL, as databases named `autoxide_tpl_…`; both are rebuilt when the test
program or its migrations change, and removed after an hour. Set
`TEST_DATABASE_TEMPLATE=off` to migrate every test database from scratch.

File storage tests also run against S3 when `TEST_S3_ENDPOINT` points at an
S3-compatible service with a bucket named `autoxide-test`. The gate starts a throwaway
S3 emulator ([moto](https://github.com/getmoto/moto)) in Docker for this; set
`GATE_S3_ENDPOINT` to use an existing service instead.
