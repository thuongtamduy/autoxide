# acme-bookmarks

An [Autoxide](https://github.com/thuongtamduy/autoxide) module in a repository of its own, and the
server `acme` that runs it next to the official modules.

| Path | What it is |
| --- | --- |
| `bookmarks/` | the module: tables, service, REST routes with OpenAPI, MCP tools, jobs, settings, tests |
| `server/` | the binary: the official modules plus this one |
| `check.sh` | format, lints, a build of the server, and every test on SQLite and PostgreSQL |
| `.github/workflows/ci.yml` | CI that installs `cargo autoxide` and runs `check.sh` on both databases |
| `Dockerfile` | image of the server (`docker build -t acme .`); deploying: [guide](https://github.com/thuongtamduy/autoxide/blob/main/docs/MODULE_GUIDE.md#deploying-a-server-with-your-module) |
| `AGENTS.md` | rules for AI agents working here (`CLAUDE.md` links to it; a short version for Cursor in `.cursor/rules/`) |

The Rust API of the core: [`autoxide_kernel` reference](https://thuongtamduy.com/autoxide/latest/api/autoxide_kernel/).

## Run it

`curl` 7.82+ for `--json`; `jq` only picks the token out.

```bash
./check.sh                                  # SQLite; add POSTGRES_URL=postgres://… for PostgreSQL too
cargo run -p acme-server -- migrate up
cargo run -p acme-server -- user create --email you@example.com --name "You" --admin   # prints the password once
cargo run -p acme-server -- serve           # in another terminal; API document at /api/v1/openapi.json, MCP at /mcp

API=http://127.0.0.1:8080
TOKEN=$(curl -sS $API/api/v1/auth/login --json '{"email":"you@example.com","password":"<printed password>"}' | jq -r .data.access_token)
# The built-in admin role requires two-step sign-in: turn it on once with an authenticator app (answers `secret`),
# then the same token works. Steps: https://github.com/thuongtamduy/autoxide/blob/main/docs/GETTING-STARTED.md#your-first-requests
curl -sS $API/api/v1/auth/me/mfa/totp -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"current_password":"<printed password>"}'
curl -sS $API/api/v1/auth/me/mfa/totp/confirm -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"code":"<6 digits from the app>"}'
curl -sS $API/api/v1/bookmarks -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"url":"https://www.rust-lang.org/","title":"Rust"}'
curl -sS $API/api/v1/bookmarks -H "Authorization: Bearer $TOKEN"
```

## Next

1. Rewrite the table, the service, the descriptions and `bookmarks/locales/vi.json` for your feature; rename `acme`.
2. `cargo autoxide check` checks the rules of the core (`./check.sh` runs it when installed; install with
   `cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli`, the tag of `Cargo.toml`).
3. To upgrade Autoxide, change the `tag` of the three `autoxide*` lines in `Cargo.toml`.

Every part is explained in [Writing a module](https://github.com/thuongtamduy/autoxide/blob/main/docs/MODULE_GUIDE.md).
