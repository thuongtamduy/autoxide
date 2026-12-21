# Getting started

| Goal | Section |
| --- | --- |
| Look around (no settings) | [1. The demo](#1-the-demo-about-two-minutes) |
| A real single-server install | [2. The quickstart](#2-the-quickstart-a-real-single-server-install) |
| Write the modules of your product | [3. Your own module](#3-your-own-module-cargo-autoxide-new) |
| Work on Autoxide itself | [4. Contributing](#4-working-on-autoxide-itself) |

## 1. The demo (about two minutes)

`autoxide demo` is a throw-away server. On first start it creates the folder `autoxide-demo` (`--dir` to change it)
with a SQLite database, random secrets, an administrator `admin@example.com` (password and two-step sign-in secret
printed on screen: the built-in `admin` role requires two-step sign-in) and the
reference data (Vietnamese administrative units, `GET /api/v1/address/provinces`). Running it again keeps the data.

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
# keep the data in a volume:
docker run --rm -it -p 127.0.0.1:8080:8080 -v autoxide-demo:/var/lib/autoxide/data \
  ghcr.io/thuongtamduy/autoxide:latest demo --dir data
```

Without Docker: download the file for your system from the
[release page](https://github.com/thuongtamduy/autoxide/releases/latest) (`x86_64-` / `aarch64-unknown-linux-gnu`,
`aarch64-` / `x86_64-apple-darwin`, `x86_64-pc-windows-msvc` `.zip`), unpack, run `./autoxide demo`. Verify it with
[`VERIFYING.md`](VERIFYING.md). The macOS and Windows files are not signed with a vendor certificate: on macOS run
`xattr -d com.apple.quarantine ./autoxide`; on Windows choose "More info", "Run anyway".

Then open `http://127.0.0.1:8080/api/docs` (API reference) and sign in with the printed account.

- **Port busy**: `AUTOXIDE_HTTP_ADDRESS=127.0.0.1:8081 ./autoxide demo` (there is no `AUTOXIDE_PORT`); with Docker
  `-p 127.0.0.1:8081:8080`.
- **Isolated**: the demo ignores `DATABASE_URL` (`--database-url` to override) and turns off SMTP, S3 and
  OpenTelemetry from your environment (`--keep-external-services` to keep them): mail goes to files, uploads stay in
  the folder.
- **Not for production**: secrets sit in a plain file, and the reference page loads its viewer from a public CDN.
- The server holds no business module; the sample module `notes` is not in the release files or the image.

### Your first requests

`--json` needs curl 7.82+; without `uuidgen` use `cat /proc/sys/kernel/random/uuid`.

```bash
API=http://127.0.0.1:8080
# Sign in in two steps: the password answers `mfa_token`, then send the current 6-digit code — from
# `oathtool --totp -b <printed secret>`, or an authenticator app given the printed secret or otpauth URI.
MFA=$(curl -sS $API/api/v1/auth/login --json '{"email":"admin@example.com","password":"<printed password>"}' | jq -r .data.mfa_token)
TOKEN=$(curl -sS $API/api/v1/auth/login/mfa --json "{\"mfa_token\":\"$MFA\",\"code\":\"<6-digit code>\"}" | jq -r .data.access_token)

curl -sS $API/api/v1/auth/roles -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" --json '{
  "name": "uploader",
  "description": "Uploads files",
  "permissions": ["files.upload"]
}'

curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $TOKEN"
```

An administrator made with `autoxide user create --admin` (or `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`) has no two-step
sign-in yet: `POST /api/v1/auth/login` answers a token at once, but it holds no permission (`GET /api/v1/auth/me`
shows `"mfa_required": true`; other requests answer 403 `mfa_enrollment_required`). Turn it on once with that token:

```bash
curl -sS $API/api/v1/auth/me/mfa/totp -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"current_password":"<password>"}'      # add data.secret (or data.otpauth_url as a QR code) to an app
curl -sS $API/api/v1/auth/me/mfa/totp/confirm -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"code":"<6 digits from the app>"}'     # keep the recovery codes it answers
```

The same token works from then on; later sign-ins take the two steps above. A code works once: right after
`confirm`, wait for the next code (30 seconds) before signing in again, or `auth.invalid_mfa_code` ("wrong, expired
or already used") answers.

Give the role to a user with `PUT /api/v1/auth/users/{id}/roles`. Every endpoint, its fields and its permission are
in `/api/docs`; task guides are in [`guides/`](guides/README.md).

### Your first organization tree

Every tenant starts with one unit type, `tenant`, and one root unit of that type (named `Default`); both appear on the
first request that touches the organization tree. Create your own types first (permission
`organizations.types.manage`; the admin account has it), then units under the root (`organizations.units.write`):

```bash
H="Authorization: Bearer $TOKEN"
ROOT=$(curl -sS "$API/api/v1/organizations/units?type=tenant" -H "$H" | jq -r '.data[0].id')

curl -sS $API/api/v1/organizations/unit-types -H "$H" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"code": "region", "name": "Region"}'

curl -sS $API/api/v1/organizations/units -H "$H" -H "Idempotency-Key: $(uuidgen)" \
  --json "{\"parent_id\": \"$ROOT\", \"unit_type\": \"region\", \"name\": \"North\"}"
```

A unit whose `unit_type` does not exist answers `organizations.unit_type_not_found`: create the type first.

### Calling the API from a browser (CORS)

List the web app's origins (exact scheme, host and port) in `AUTOXIDE_HTTP_CORS_ORIGINS`, comma-separated; `*` only
for trying things out:

```bash
AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173,http://localhost:3000 ./autoxide demo
```

The browser may send `Authorization`, `Accept`, `Content-Type`, `Accept-Language`, `If-Match`, `If-None-Match`,
`If-Range`, `Range`, `Idempotency-Key`, `Autoxide-Tenant`, `X-Request-Id` and `Last-Event-ID` with `GET`, `POST`, `PUT`, `PATCH`, `DELETE`. Readable answer
headers, tokens without cookies and a whole client: [Building a web app](guides/web-app.md).

## 2. The quickstart (a real single-server install)

Docker Compose, a data volume, your own secrets: [README Quickstart](../README.md#quickstart). PostgreSQL, several
servers, HTTPS: [`DEPLOY.md`](DEPLOY.md).

## 3. Your own module (`cargo autoxide new`)

Your product's features live in modules in your own repository; no copy of Autoxide needed. Needs Rust 1.99+
([rustup.rs](https://rustup.rs), `rustup update stable`). `vX.Y.Z` is the release you build on (release page);
PostgreSQL tests also need a PostgreSQL 16+ user that may `CREATE DATABASE`.

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks     # module `bookmarks`, server `acme`, tests, CI, README, AGENTS.md
cd bookmarks && ./check.sh       # format, lints, tests on SQLite; first run 10–15 min (compiles the core), then seconds
cargo autoxide check             # the rules of the core, with how to fix each finding
cargo run -p acme-server -- migrate up && cargo run -p acme-server -- serve
```

Need something newer than the last release (or no release exists yet)? Build on a checkout of the repository instead of
a tag; the generated `Cargo.toml` then points at that folder by path, so switch to a tag before you share the repository:

```bash
git clone https://github.com/thuongtamduy/autoxide ~/autoxide
cargo install --path ~/autoxide/crates/cli --locked
cargo autoxide new bookmarks --core-path ~/autoxide
```

`cargo autoxide new --help` lists the options. Next: [Writing a module](MODULE_GUIDE.md) explains every part, then
[module recipes](guides/module-recipes.md) add one part at a time. The Rust API you code against (kernel, test kit) is
in the [API reference](https://thuongtamduy.com/autoxide/latest/api/autoxide_kernel/).

## 4. Working on Autoxide itself

Open the repository in a Codespace or a VS Code dev container (`.devcontainer/`: pinned Rust, the gate's tools,
PostgreSQL, port 8080), or on your own machine:

```bash
cargo xtask doctor      # read-only: the tools you need, one install command each
./gate.sh --quick       # what "done" means before a commit
```

Rules: [`AGENTS.md`](../AGENTS.md) and [`CONTRIBUTING.md`](../.github/CONTRIBUTING.md).
