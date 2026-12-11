# Build and run from source

For working on the code or building your own binary. To only run Autoxide: [`GETTING-STARTED.md`](GETTING-STARTED.md),
[README](../README.md#try-it-with-docker-no-build). Installing and running the server:
[`DEPLOY.md`](DEPLOY.md#b-one-binary-with-sqlite); operating it: [`OPERATIONS.md`](OPERATIONS.md); AI agents over MCP:
[`guides/mcp.md`](guides/mcp.md).

## Requirements

- [Rust](https://rustup.rs): `rustup` installs the toolchain pinned in `rust-toolchain.toml` on first `cargo` run.
- A C compiler (SQLite and libwebp are bundled into the binary; Debian / Ubuntu: `sudo apt install build-essential`).
- Full quality gate only: [Docker](https://docs.docker.com/get-docker/) and
  [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny) (`cargo install cargo-deny --locked`).

**Build time:** the first build (`cargo build --release` or `docker build`) compiles several hundred crates — roughly
20 minutes to over an hour; at least 4 GB RAM (8 GB comfortable; raise Docker Desktop's memory limit if a build is
killed). Later builds reuse the cache.

**Behind a company proxy:** `cargo` and `rustup` read `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`. `docker build` does not
inherit them: pass build arguments (not kept in the image) or set `proxies` in `~/.docker/config.json` (applies to every
build, `docker compose build` included):

```bash
docker build --build-arg HTTPS_PROXY=http://proxy.example.com:3128 --build-arg HTTP_PROXY=http://proxy.example.com:3128 --build-arg NO_PROXY=localhost,127.0.0.1 -t autoxide .
```

A proxy that inspects HTTPS with its own certificate breaks downloads inside the build: use the released image.

## Build, test, gate

```bash
git clone https://github.com/thuongtamduy/autoxide.git autoxide && cd autoxide
cargo run -p autoxide -- --help   # build and run the CLI
cargo test --workspace            # tests on SQLite, no setup
./gate.sh                         # fmt, lints, boundary checks, dependency audit, tests on SQLite and PostgreSQL (Docker)
git config core.hooksPath .githooks   # once: pre-commit secret scan (if gitleaks is installed) and format check
```

Every setting has a working default; settings come from the environment and `.env` (environment wins). The list with
descriptions is [`.env.example`](../.env.example) (generated from the code); `autoxide config` shows current values and
reports every problem at once (exit 2).

## Tests against your own PostgreSQL

| Variable | Effect |
| --- | --- |
| `TEST_DATABASE_URL=postgres://user:password@localhost:5432/postgres` | Tests use PostgreSQL (19 recommended; 16, 18 supported). The user needs `CREATE DATABASE`; each test creates and drops its own database. Unset: SQLite |
| `GATE_POSTGRES_URL` | Make `./gate.sh` use an existing server instead of a Docker container |
| `TEST_DATABASE_TEMPLATE=off` | Migrate every test database from scratch instead of copying a template (templates: `autoxide-templates/` in the temp directory and `autoxide_tpl_…` databases; rebuilt when the test program or migrations change, removed after an hour) |
| `TEST_S3_ENDPOINT` | Also run file storage tests against an S3-compatible service with bucket `autoxide-test` (the gate starts a [moto](https://github.com/getmoto/moto) emulator) |
| `GATE_S3_ENDPOINT` | Make the gate use an existing S3 service |
