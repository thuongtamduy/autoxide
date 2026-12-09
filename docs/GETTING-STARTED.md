# Getting started

Three ways to try Autoxide, from least to most work. All three give you the same server: the REST API,
the OpenAPI document, the MCP endpoint for AI agents, and an administrator account.

## 1. The demo (about two minutes)

`autoxide demo` is a throw-away server for looking around. It needs no settings. On first start it
creates the folder `autoxide-demo` (change it with `--dir`) with a SQLite database, random secrets, an
administrator `admin@example.com` and the reference data (the Vietnamese administrative units, at
`GET /api/v1/address/provinces`). It prints the password on screen. Run it again and it continues with the same data. Stop it with Ctrl+C.

With Docker:

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
```

The data is gone when the container stops. To keep it, add a volume and put the demo folder in it:

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 -v autoxide-demo:/var/lib/autoxide/data \
  ghcr.io/thuongtamduy/autoxide:latest demo --dir data
```

With a downloaded binary (no Docker and no Rust needed): take the file for your system from the
[release page](https://github.com/thuongtamduy/autoxide/releases/latest) — `x86_64-unknown-linux-gnu` or
`aarch64-unknown-linux-gnu` for Linux, `aarch64-apple-darwin` (Apple silicon) or `x86_64-apple-darwin` (Intel) for a Mac,
`x86_64-pc-windows-msvc` (`.zip`) for Windows — unpack it and run
`./autoxide demo` (`autoxide.exe demo` on Windows). The release files have a checksum and a build
attestation: [`VERIFYING.md`](VERIFYING.md). The macOS and Windows files are not signed with an Apple
or Microsoft certificate, so the system may warn the first time:

- macOS: `xattr -d com.apple.quarantine ./autoxide`, then run it again.
- Windows: SmartScreen, "More info", "Run anyway".

Then open `http://127.0.0.1:8080/api/docs` for the API reference and sign in with the printed
administrator account (`POST /api/v1/auth/login`).

### Your first requests

Sign in, keep the token, create a role and list the roles (`jq` is only used to pick the token out; `--json`
needs curl 7.82 or newer; `uuidgen` makes a random id, and on a minimal Linux without it `cat /proc/sys/kernel/random/uuid` does the same). Use the password the demo printed:

```bash
API=http://127.0.0.1:8080
TOKEN=$(curl -sS $API/api/v1/auth/login --json '{"email":"admin@example.com","password":"<printed password>"}' | jq -r .data.access_token)

curl -sS $API/api/v1/auth/roles -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" --json '{
  "name": "uploader",
  "description": "Uploads files",
  "permissions": ["files.upload"]
}'

curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $TOKEN"
```

The new role shows up in the list, next to the built-in ones; give it to a user with
`PUT /api/v1/auth/users/{id}/roles`. Every endpoint, with its fields and the permission it needs, is in the API
reference at `/api/docs`. The server holds no business module: the modules of your product are yours to write
(section 3). The sample module `notes` (a teaching example for module authors) is not part of the release files or
the Docker image.

### If the port is busy

The demo checks the port before it prints anything. If `127.0.0.1:8080` is taken, it stops with an error that names the
fix: `AUTOXIDE_HTTP_ADDRESS=127.0.0.1:8081 ./autoxide demo` (the variable name is exactly that; there is no
`AUTOXIDE_PORT`). With Docker, publish another host port instead: `-p 127.0.0.1:8081:8080`.

The demo always uses its own SQLite file in the demo folder: it ignores `DATABASE_URL` from your environment and `.env`, so it cannot touch a real database. `--database-url <url>` points it at another database on purpose.

The demo also turns off outside services from your environment (SMTP mail, S3 file storage, OpenTelemetry): mail is written to files and uploads stay in the demo folder. `--keep-external-services` keeps them on purpose.

Not for production: the secrets sit in a plain file in the demo folder, and the API reference page
loads its viewer script from a public CDN.

### Calling the API from a browser (CORS)

A web app on another origin — `http://localhost:5173` from Vite, `http://localhost:3000` from Next.js — is
blocked by the browser ("blocked by CORS policy") until the server allows that origin. List the origins in
`AUTOXIDE_HTTP_CORS_ORIGINS`, separated by commas (exact scheme, host and port, no trailing slash):

```bash
AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173,http://localhost:3000 ./autoxide demo
```

With Docker: `docker run --rm -it -p 127.0.0.1:8080:8080 -e AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173
ghcr.io/thuongtamduy/autoxide:latest demo`. `*` allows any origin; keep it for trying things out.

- The browser may send `Authorization`, `Content-Type`, `Accept-Language`, `If-Match`, `If-None-Match`,
  `Idempotency-Key`, `Autoxide-Tenant` and `X-Request-Id`, with `GET`, `POST`, `PUT`, `PATCH` and `DELETE`.
- JavaScript may read these headers of an answer: `ETag`, `Location`, `Retry-After`, `X-Request-Id`,
  `Idempotent-Replayed`, `Content-Disposition`, `Content-Range`, `Accept-Ranges`, `Link`, `Deprecation`,
  `Sunset` and `Mcp-Session-Id`.
- Sign-in uses bearer tokens in the `Authorization` header, not cookies: do not set
  `credentials: "include"`.

Next: [Building a web app with Autoxide](guides/web-app.md) — the TypeScript client, signing in and
staying signed in, `ETag`, errors, files and live updates, with a whole `api.ts` to copy.

## 2. The quickstart (a real single-server install)

Docker Compose, a volume for the data, secrets of your own: see the Quickstart in the
[README](../README.md#quickstart). For PostgreSQL, several servers and HTTPS: [`DEPLOY.md`](DEPLOY.md).

## 3. Your own module (`cargo autoxide new`)

The business features of your product (orders, bookings, posts…) live in modules of your own, in a repository of
your own — no copy of Autoxide needed. Install the
`cargo autoxide` command once (Rust from [rustup.rs](https://rustup.rs); `vX.Y.Z` is the release you build on, see the
release page), then create and test the module. The command needs Rust 1.99 or newer (`rustup update stable`; an older
`cargo` stops with "requires rustc 1.99 or newer"). A release only has the command if its tag contains `crates/cli`
(`v0.21.0` does not): until the next release, install from the main branch (`--branch main` in place of `--tag vX.Y.Z`) and
give `cargo autoxide new` the path of a checkout of Autoxide with `--core-path <checkout>`.

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks     # module `bookmarks`, a server `acme` that runs it, tests, CI, README, AGENTS.md
cd bookmarks && ./check.sh       # format, lints, every test on SQLite (the first build takes 10–25 minutes on a 4-core machine: an outside module recompiles the whole core)
cargo autoxide check             # the rules of the core, with how to fix each finding
```

`--entity <name>` names one record when it is not the module name without its final `s`, `--dir <folder>` picks the
folder, `--db postgres` writes a PostgreSQL `DATABASE_URL` in `.env.example`. What each generated part does:
[Writing a module in your own repository](guides/writing-a-module.md).

## 4. Working on Autoxide itself

Open the repository in a Codespace (on GitHub: Code → Codespaces → Create) or in a VS Code dev container
(`.devcontainer/` is ready: the pinned Rust toolchain, the tools of the gate and a PostgreSQL for the tests, port 8080
forwarded), or on your own machine check what is missing:

```bash
cargo xtask doctor      # read-only: lists the tools you need, with one install command each
./gate.sh --quick       # what "done" means before a commit
```

When `cargo xtask check` reports a violation it prints a `how to fix:` line under it. Rules for
contributors and AI agents: [`AGENTS.md`](../AGENTS.md) and [`CONTRIBUTING.md`](../CONTRIBUTING.md).
