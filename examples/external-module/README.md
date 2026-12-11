# acme-bookmarks

An [Autoxide](https://github.com/thuongtamduy/autoxide) module in a repository of its own, and the
server `acme` that runs it next to the official modules. [Tiếng Việt](README.vi.md)

| Path | What it is |
| --- | --- |
| `bookmarks/` | the module: tables, service, REST routes with OpenAPI, MCP tools, jobs, settings, tests |
| `server/` | the binary: the official modules plus this one |
| `check.sh` | format, lints, a build of the server, and every test on SQLite and PostgreSQL |
| `.github/workflows/ci.yml` | CI that runs `check.sh` on both databases |
| `AGENTS.md` | rules for AI agents working here (`CLAUDE.md` links to it); short versions for Cursor (`.cursor/rules/`) and Copilot (`.github/copilot-instructions.md`) |

## Run it

```bash
./check.sh                                  # SQLite only
POSTGRES_URL=postgres://postgres:postgres@127.0.0.1:5432/postgres ./check.sh
cargo run -p acme-server -- migrate up
cargo run -p acme-server -- serve
```

The API document is at `/api/v1/openapi.json` and the MCP endpoint at `/mcp`.

## Try it

Three steps, with the server from the previous block (`curl` 7.82 or newer for `--json`; `jq` only picks the token out):

```bash
# 1. Create the tables, then an administrator (the password is printed once).
cargo run -p acme-server -- migrate up
cargo run -p acme-server -- user create --email you@example.com --name "You" --admin

# 2. Start the server in another terminal: cargo run -p acme-server -- serve
API=http://127.0.0.1:8080
TOKEN=$(curl -sS $API/api/v1/auth/login --json '{"email":"you@example.com","password":"<printed password>"}' | jq -r .data.access_token)

# 3. Save a bookmark, then list your bookmarks.
curl -sS $API/api/v1/bookmarks -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"url":"https://www.rust-lang.org/","title":"Rust"}'
curl -sS $API/api/v1/bookmarks -H "Authorization: Bearer $TOKEN"
```

## Next

1. Rewrite the table, the service, the descriptions and `bookmarks/locales/vi.json` for your feature,
   and rename `acme` to a name of your own.
2. Check the architecture rules: `cargo autoxide check` (install once with
   `cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli`, the same tag
   as in `Cargo.toml`; `./check.sh` runs it when it is installed).
3. To upgrade Autoxide, change the `tag` of the three `autoxide*` lines in `Cargo.toml`.

Every part is explained in the guide
[Writing a module in your own repository](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/writing-a-module.md).
