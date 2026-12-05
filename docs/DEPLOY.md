# Installing and deploying Autoxide

[Tiếng Việt](DEPLOY.vi.md)

This guide takes you from nothing to a running server you can keep up to date and back
up. Pick one of the two ways to run it (a third, one container with SQLite and no build,
is in [section C](#c-one-container-with-sqlite)):

| | Docker Compose with PostgreSQL | One binary with SQLite |
| --- | --- | --- |
| Good for | Production, several people writing at once, several servers | A small installation on one machine, trying Autoxide |
| You need | Docker with the Compose plugin | Rust (to build) or a built binary; nothing else |
| Database | PostgreSQL 19 (recommended; 16 and 18 are also supported), in a container | A file, `data/autoxide.sqlite` |

You can start with SQLite and move to PostgreSQL later without losing data (see
[Moving from SQLite to PostgreSQL](#moving-from-sqlite-to-postgresql)).

Some protections depend on you rather than on the server: TLS at a reverse proxy, the secret and key
settings, encrypted off-site backups, a database reachable only by the server. The list, and which threats each step
covers, is in [Operator responsibilities](THREAT_MODEL.md#operator-responsibilities) of the threat model.

## A. Docker Compose with PostgreSQL

### 1. Get the code and set the secrets

```bash
git clone https://github.com/thuongtamduy/autoxide.git autoxide
cd autoxide
```

Create a file named `.env` next to `compose.yml` with three secrets. Never commit it.

```bash
printf 'POSTGRES_PASSWORD=%s\nAUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -hex 24)" "$(openssl rand -base64 48 | tr -d '\n')" \
  "$(openssl rand -base64 48 | tr -d '\n')" > .env
chmod 600 .env
```

- `POSTGRES_PASSWORD` protects the database.
- `AUTOXIDE_AUTH_TOKEN_SECRET` signs access tokens. To change it without signing anyone out
  (as a routine, every few months): put the new value in it and the old one in
  `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` on every server, restart them, and remove
  `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` after `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS` (15 minutes by
  default): tokens signed with the old key are accepted until they expire. Changing it without
  the old key signs every access token out.
- `AUTOXIDE_SECRET_KEY` signs short-lived tokens (forms, anti-spam), keys the hashes of
  visitors' IP addresses and encrypts the secrets the server keeps (two-step sign-in, webhook
  signing secrets). Kept outside the database, a copy of the database (a backup) reveals
  neither those addresses nor those secrets. **It is required in production**: the server refuses
  to start without it when `AUTOXIDE_HTTP_PUBLIC_URL` starts with `https://` (or with
  `AUTOXIDE_TENANCY_MODE=multi`), and the error says how to make one (`openssl rand -base64 48`).
  A development server (no public URL, or an `http://` one) still runs without it.
- To change `AUTOXIDE_SECRET_KEY` later: put the new value in it and the old one in
  `AUTOXIDE_SECRET_KEY_PREVIOUS`, restart, run `autoxide secrets reseal`, then remove
  `AUTOXIDE_SECRET_KEY_PREVIOUS`. Setting it for the first time on a server that ran without it
  needs no extra step: the key the server kept in the database still opens what it encrypted.

### 2. Start

```bash
docker compose up -d --build
```

The first build compiles everything from source: count on roughly 20 minutes to well over an hour,
and at least 4 GB of memory for Docker. Behind a company proxy, give Docker the proxy first (see
[Requirements](BUILD-FROM-SOURCE.md#requirements)).

Or skip building and use a released image (see the project's GitHub releases):

```bash
echo 'AUTOXIDE_IMAGE=ghcr.io/<owner>/autoxide:<version>' >> .env
docker compose up -d --no-build
```

Released images run on `linux/amd64` and `linux/arm64` (for example AWS Graviton or a
Raspberry Pi 4 and newer). `<version>` is a release such as `0.12.0`, or `0.12` to follow its
bug fixes. Each image is built by the project's `Release` workflow on GitHub and carries a
signed build provenance and a signed list of its components (SBOM). Before you run an image,
check that it was built from this repository with the
[GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify oci://ghcr.io/<owner>/autoxide:<version> --owner <owner>
```

It prints the workflow, commit and tag the image was built from, and fails if the image
was not built by this repository. The SBOM (SPDX) is attached to each GitHub release as
`sbom.spdx.json`; check that it belongs to the image and read it with:

```bash
gh attestation verify oci://ghcr.io/<owner>/autoxide:<version> --owner <owner> \
  --predicate-type https://spdx.dev/Document/v2.3 --format json \
  | jq '.[0].verificationResult.statement.predicate.packages[].name'
```

Compose starts PostgreSQL, upgrades the database once (the `upgrade` service runs
`autoxide upgrade`, see [Upgrading with one command](#upgrading-with-one-command)), then starts the
server on `127.0.0.1:8080`. Check it:

```bash
curl http://127.0.0.1:8080/health/ready
```

`{"data":{"status":"ok"}}` means the server and its database are ready.

The image is distroless: it has no shell, `curl` or package manager (a smaller surface to attack and to patch), and runs as user
`10001`. It checks itself with its own binary: `autoxide healthcheck` asks the server on this machine for `/health/ready`
(`--live` for `/health/live`) and exits `0` when it answers 200. The image's `HEALTHCHECK` and the `app` service of
`compose.yml` use it, so `docker compose ps` shows `healthy`. To look inside a running container use
`docker debug` or `kubectl debug` (an ephemeral container with tools), not `docker exec … sh`: there is no `sh`.

### 3. Create the first administrator

```bash
docker compose run --rm app user create --email you@example.com --name "Your Name" --admin
```

A strong password is printed once; store it in your password manager. Sign in with
`POST /api/v1/auth/login`; the whole API is described at
`http://127.0.0.1:8080/api/v1/openapi.json`.

### 4. Put it on the internet

The server speaks plain HTTP on `127.0.0.1:8080` only. Put a reverse proxy in front that
terminates TLS. With [Caddy](https://caddyserver.com), which gets certificates by
itself, the whole configuration (`/etc/caddy/Caddyfile`) is:

```text
api.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Autoxide compresses JSON and text responses itself (gzip or brotli, whichever the client
accepts; images and other files are sent as they are), so the proxy needs no `encode`
directive. If your proxy or CDN already compresses, set `AUTOXIDE_HTTP_COMPRESSION=false` so the
work is not done twice.

Then tell Autoxide which header carries the real client address, so that rate limiting
counts clients and not the proxy. Add to `.env` and restart:

```bash
echo 'AUTOXIDE_HTTP_CLIENT_IP_HEADER=X-Forwarded-For' >> .env
docker compose up -d
```

**More than one proxy.** Each proxy adds the address that connected to it at the end of
`X-Forwarded-For`; whatever comes before was sent by the client and can be forged. Set
`AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` to the number of your own proxies a request passes
through (default `1`). A common case is a website server (such as Next.js) that calls the API
for its visitors, behind a CDN:

```text
browser ──▶ CDN ──▶ website server ──▶ Caddy ──▶ Autoxide
            adds     adds the CDN       adds the website
            browser  address            server address
X-Forwarded-For:  browser, CDN, website-server
                  ▲ 3rd from the end → AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT=3
```

The website server must forward the `X-Forwarded-For` it received (and add the CDN address,
as proxies do); otherwise every visitor looks like one client. With a count, none of your
proxies may be reachable directly from the internet, or clients can choose their address.

**Proxies the internet can reach.** When a visitor could skip the CDN and call your website
server directly, or requests take different paths, a count is wrong for some of them. List
the addresses of your proxies instead, as single addresses and ranges:

```bash
echo 'AUTOXIDE_HTTP_TRUSTED_PROXIES=10.0.0.0/8, 198.51.100.0/24' >> .env
```

This replaces `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`. Autoxide then reads the header only when
the connection comes from one of these addresses, and takes the last address in the header
that is not one of them. Your CDN publishes its address ranges; keep the list up to date when
they change.

Without `AUTOXIDE_SECRET_KEY` the server does not start in production (an `https://` public URL);
on a development server the startup log and `autoxide doctor` warn instead (see the table below).

Add other settings the same way: every setting is listed, with its default, in
[`.env.example`](../.env.example). Settings `compose.yml` does not pass on yet go under
`environment:` of the `x-autoxide` block.

### 5. Update

```bash
git pull
docker compose up -d --build
```

The `upgrade` service runs `autoxide upgrade` before the new server starts: it backs up the databases
that have pending migrations into the `backups` volume, migrates them and checks the result. When it
fails or refuses (its report says why: `docker compose logs upgrade`), the server does not start and
the database is either unchanged or can be rolled back as the report says. With nothing pending (an
ordinary restart) it does nothing.

To go back to the release you came from, use the new image (only it can revert its own
migrations), then the old one:

```bash
docker compose stop app
docker compose run --rm upgrade rollback --to <old version> --dry-run
docker compose run --rm upgrade rollback --to <old version> --yes
# set AUTOXIDE_IMAGE (or check out the old compose.yml) back to <old version>, then:
docker compose up -d
```

If the rollback refuses, restore the backup the upgrade took: it is in the `backups` volume, under
`/var/lib/autoxide/backups/upgrade-<from>-to-<to>-<time>/` (see "Back up and restore" below for
`autoxide restore`). Old backups stay there: delete the folders you no longer need.

**The `backups` volume with the 0.21.0 image:** the image creates `/var/lib/autoxide/backups` for
the server's user only from the release after 0.21.0. A `backups` volume first created by a 0.21.0
container is owned by `root`, so a backup into it is refused and the server does not start. Docker
gives an empty volume the owner of the image's folder when a newer image first uses it, so this only
happens when the 0.21.0 image itself has migrations to apply (a database from before 0.21.0). Then
either take your own backup and run `docker compose run --rm upgrade upgrade --no-backup` once, or
let the server's user own the volume:
`docker run --rm -v <project>_backups:/backups alpine chown 10001:10001 /backups`.

**Updating from 0.17 or earlier:** experimental modules (bookings, newsletter, comments, support,
conversations, analytics, reporting, automations) no longer run unless `AUTOXIDE_MODULES` names
them. Nothing is deleted, and the startup log and `autoxide doctor` tell you when the database
holds data of a module that is off, with the line to add — see
[MODULES.md](MODULES.md#upgrading-from-017-or-earlier). This applies to setups B and C too.

**Updating to the release with the content word index** (migration `content.m0036_word_index`): the
migration fills the new table `content_published_words` with the words of every published entry, in
batches, then builds its index and one more index on `content_published`. On a large site it takes longer and holds the migration lock meanwhile:
update in a quiet hour. This applies to setups B and C too.

### 6. Back up and restore

```bash
mkdir -p backups && sudo chown 10001 backups
docker compose run --rm -v "$PWD/backups:/backups" app backup "/backups/$(date +%F)"
```

The backup is a directory holding a copy of the database (as a SQLite file) and of every
stored file; it can be taken while the server runs. Copy it somewhere else — another
machine or object storage. To restore into a fresh installation, start PostgreSQL
alone, restore (`--no-deps` keeps Compose from applying migrations first: restore needs
an empty database), then start everything:

```bash
docker compose up -d --wait postgres
docker compose run --rm --no-deps -v "$PWD/backups:/backups" app restore /backups/2026-11-11
docker compose up -d
```

Restore only backups you made yourself.

### 7. Move from PostgreSQL 18 to 19

`compose.yml` uses PostgreSQL 19, the recommended version (16 and 18 remain supported). An installation started
with PostgreSQL 18 keeps its data in `/var/lib/postgresql/18/` of the `postgres` volume; PostgreSQL 19 does not read
it and starts with an **empty** database next to it (the old data stays untouched). Move the data with a backup:

1. While PostgreSQL 18 still runs (before you pull the new `compose.yml`), take a backup as in step 6.
2. Pull the new `compose.yml`, then start PostgreSQL 19 alone and restore into it:

   ```bash
   docker compose stop app
   docker compose up -d --wait postgres
   docker compose run --rm --no-deps -v "$PWD/backups:/backups" app restore /backups/<date>
   docker compose up -d
   ```

3. Check the data, then remove the old directory when you no longer need it:
   `docker compose exec postgres rm -rf /var/lib/postgresql/18`.

To stay on PostgreSQL 18 instead, keep the `image:` line of your current `compose.yml`.

## B. One binary with SQLite

### 1. Get the binary

**Option 1: a ready-made binary from the release page.** Download the file for your machine from the
[Releases page](https://github.com/thuongtamduy/autoxide/releases) (Linux: `autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`
or `…-aarch64-…`; macOS: `…-aarch64-apple-darwin.tar.gz` or `…-x86_64-apple-darwin.tar.gz`; Windows:
`…-x86_64-pc-windows-msvc.zip`) together with `SHA256SUMS`, then check, unpack and install it (replace `X.Y.Z`; to also check the
signature, see [VERIFYING.md](VERIFYING.md)):

```bash
sha256sum --check --ignore-missing SHA256SUMS      # must print OK for your file
tar -xzf autoxide-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 755 autoxide-X.Y.Z-x86_64-unknown-linux-gnu/autoxide /usr/local/bin/autoxide
autoxide --version
```

If `autoxide --version` fails with `GLIBC_2.… not found`, your system is older than the build machine: use option 2
or the Docker setup (C).

On macOS the commands are the same (use `shasum -a 256 --check --ignore-missing SHA256SUMS` if `sha256sum` is missing). On
Windows, unpack the `.zip` and run `autoxide.exe`. The macOS and Windows files are for trying and developing; a
production server should run on Linux. They are not signed with an Apple or Microsoft certificate: see
[VERIFYING.md](VERIFYING.md#the-macos-and-windows-binaries) and
[GETTING-STARTED.md](GETTING-STARTED.md#1-the-demo-about-two-minutes).

**Option 2: build it yourself.** Install Rust from [rustup.rs](https://rustup.rs) (the right version is picked from
`rust-toolchain.toml`) and a C compiler — SQLite and libwebp are compiled into the binary
(on Debian or Ubuntu: `sudo apt install build-essential`) — then:

```bash
cargo build --release --locked -p autoxide
sudo install -m 755 target/release/autoxide /usr/local/bin/autoxide
```

Build from the repository, as above: its `.cargo/config.toml` builds the bundled
SQLite with `LIBSQLITE3_FLAGS="-DSQLITE_ENABLE_QPSG"`, which lets SQLite reuse compiled statements instead of
re-compiling them on every run (about half the CPU per request on SQLite; results are the same). A binary built
anywhere else — a workspace of your own with extra modules, a `cargo install` — needs the same setting: copy that
file, or set the variable in the environment of `cargo build`. `autoxide doctor` warns when it is missing.

### 2. Prepare a directory

```bash
sudo useradd --system --home-dir /var/lib/autoxide --create-home autoxide
sudo -u autoxide sh -c 'cd /var/lib/autoxide && printf "AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n" "$(openssl rand -base64 48 | tr -d "\n")" "$(openssl rand -base64 48 | tr -d "\n")" > .env && chmod 600 .env'
```

Autoxide reads `.env` from the directory it runs in and keeps everything it writes in
`data/` there: the database `data/autoxide.sqlite`, uploaded files `data/files`, and mail
`data/mail` until SMTP is configured.

### 3. Migrate and create the first administrator

```bash
cd /var/lib/autoxide
sudo -u autoxide autoxide migrate up
sudo -u autoxide autoxide user create --email you@example.com --name "Your Name" --admin
```

Lost the device of your only administrator account with two-step sign-in on? Turn it off from
the server, then sign in with the password and turn it on again:

```bash
sudo -u autoxide autoxide user reset-mfa --email you@example.com
```

Lost the devices holding its passkeys? Remove them from the server, then sign in with the
password and add new ones. Other administrators can do the same through the API with the
permission `auth.passkeys.manage` (`DELETE /api/v1/auth/users/{id}/passkeys`).

```bash
sudo -u autoxide autoxide user remove-passkeys --email you@example.com
```

These three commands act on the default tenant. With several tenants
(`AUTOXIDE_TENANCY_MODE=multi`), add `--tenant <slug>` to act on the account of another tenant,
for example its first administrator:

```bash
sudo -u autoxide autoxide user create --tenant acme --email owner@acme.example --name "Owner" --admin
```

### 3b. Try it by hand

Before setting up a service, run it in the foreground and read something back. Order matters: `migrate up`
(step 3) creates the tables, and `serve` refuses to start while migrations are pending (a first start applies
about four hundred of them, which took 2–7 seconds when measured).

```bash
cd /var/lib/autoxide
sudo -u autoxide autoxide task address.import        # reference data: the administrative units of Vietnam
sudo -u autoxide autoxide serve                      # listens on 127.0.0.1:8080
```

In another terminal:

```bash
curl http://127.0.0.1:8080/health/ready
curl "http://127.0.0.1:8080/api/v1/address/provinces?limit=2"    # real data, no sign-in needed
```

The interactive API reference at `/api/docs` is off by default (it answers 404 with a hint); add
`AUTOXIDE_HTTP_API_DOCS=true` to `.env` and restart to turn it on. The raw contract is always at
`/api/v1/openapi.json`.

Another port or address: `AUTOXIDE_HTTP_ADDRESS=0.0.0.0:9000` in `.env` (the name is exactly that: there is no
`AUTOXIDE_PORT`). A misspelled `AUTOXIDE_…` variable is ignored, but `autoxide config` and the start-up log now
name it and suggest the right one.

A value with spaces or special characters in `.env` goes in double quotes (`NAME="my value"`); the error names
the variable when a line cannot be read.

### 4. Run as a service

`/etc/systemd/system/autoxide.service`:

```ini
[Unit]
Description=Autoxide
After=network-online.target
Wants=network-online.target

[Service]
User=autoxide
WorkingDirectory=/var/lib/autoxide
ExecStart=/usr/local/bin/autoxide serve
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/autoxide
# Above AUTOXIDE_HTTP_MAX_CONNECTIONS (4096) plus room for files and database connections.
LimitNOFILE=8192

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now autoxide
curl http://127.0.0.1:8080/health/ready
```

Put a reverse proxy in front as in [A.4](#4-put-it-on-the-internet) and set
`AUTOXIDE_HTTP_CLIENT_IP_HEADER` in `.env`.

### 5. Update

Build the new version, stop the service, upgrade (backup, migrations, checks — see
"Upgrading with one command"), start:

```bash
sudo systemctl stop autoxide
sudo install -m 755 target/release/autoxide /usr/local/bin/autoxide
(cd /var/lib/autoxide && sudo -u autoxide autoxide upgrade)
sudo systemctl start autoxide
```

### 6. Back up and restore

```bash
cd /var/lib/autoxide
sudo -u autoxide autoxide backup "backups/$(date +%F)"
```

To restore on a new machine, prepare the directory (steps 1–2), then run
`autoxide restore <backup directory>` there before starting the service.

With `AUTOXIDE_TENANCY_MODE=multi`, the backup holds the main database (the tenant register and
every tenant on it) and all files of the shared file storage. Add `--all` to back up every other
placement too, with its own file storage, into `placements/<name>/` of the directory; without it
the command prints a warning naming them. With `--all`, `backup.json` of the main database is
written last: if a placement fails, the command stops with an error and the directory is not a
complete backup (remove it and run again). To bring back a lost placement, restore the main
database first if it was lost too, create a new, empty database at the placement's address, then
run `autoxide restore <backup directory> --placement <name>`: it restores into that same
placement (same name and id), not into a new one. Stop the service first, as for the main
database; while the command runs, the placement is marked `migrating` and its tenants get 503.

`restore` checks the whole backup (release, modules turned off or missing, files) before it
touches the target, so a refused restore leaves the target empty: fix the setting it names and run
it again. If it stops later (disk full, connection lost), the target holds part of the data: drop
and recreate that database, then run it again.

A backup keeps the schema of its source exactly as it is: the command does not need the database
migrated first, so you can back up right before an upgrade, and the release you upgrade from can
restore that backup (`backup.json` lists the migrations it holds). A newer release restores it
too. From this release on, an older release than the source refuses it with a clear message
(earlier releases fail with a migration error). A backup written before 0.20 has no list of
migrations, so `restore` cannot tell whether it holds data of a module this build lacks: restore
those with a build that has every module the source had. Do not add files to a backup directory
(`restore` counts the files under `files/`, so even a `.DS_Store` makes it refuse). The backup holds the modules that are turned on: if
a module that is turned off still has data, the command stops and says which setting turns it on.
Keep
`AUTOXIDE_SECRET_KEY` in a safe place apart from the backups: without it, the encrypted secrets in
a backup cannot be read.

## B+. One binary with PostgreSQL, from scratch

Same as B, with a PostgreSQL server you already run (a package, a cloud database; Docker is not needed). Create
a database and a user, then put the URL in `.env` instead of the SQLite file:

```bash
sudo -u postgres psql -c "CREATE USER autoxide WITH PASSWORD 'choose-a-long-password'" \
  -c "CREATE DATABASE autoxide OWNER autoxide"
printf 'DATABASE_URL=postgres://autoxide:choose-a-long-password@127.0.0.1:5432/autoxide\n' \
  | sudo -u autoxide tee -a /var/lib/autoxide/.env > /dev/null
```

Add `AUTOXIDE_HTTP_API_DOCS=true` to `.env` too if you want the API reference page at `/api/docs`. Then B steps 3, 3b and 4 as written (`migrate up`, create the administrator, `serve`). If the server cannot connect,
the error now says why (for example "connection refused" for a wrong port) next to the pool message; `autoxide
doctor` checks the connection and says what to fix.

## C. One container with SQLite

For trying Autoxide or a small installation on one machine, without building anything. The
steps to the first run are in the README, [Try it with Docker](../README.md#try-it-with-docker-no-build).
The rules that matter after that, with `IMAGE` and `RUN` as defined there:

- By default the server does not apply migrations by itself. Starting `serve` on an empty or older
  database stops at once with `N migration(s) have not been applied to the database (first: …); run
  autoxide migrate up first` (the count and the first few names, not the whole list; `autoxide
  migrate status` lists them all; error code `kernel.migrations_pending`): run `$RUN $IMAGE migrate up`, then start it.
  On a single server you may set `AUTOXIDE_MIGRATE_ON_START=true` instead: `serve` then applies
  them on start (the main database before it opens its port; then every tenant database in the
  background, as a migration run that `GET /api/v1/kernel/placements/migrations` shows; tenants of
  a database not migrated yet get 503 until it is), under a lock so that two servers starting
  together never both migrate. With
  `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` it also creates the first administrator, and with
  `AUTOXIDE_STARTUP_TASKS` it loads reference data. For
  several servers, keep running `migrate up` once per deployment: you see what changes, and a
  failed migration stops the deployment before the new version takes requests.
- Everything the server writes is in the volume `autoxide-data` (`/var/lib/autoxide/data`):
  the database, uploaded files, and mail until SMTP is configured. A container started without
  that volume keeps its data only until it is removed.
- `docker run -p 8080:8080` publishes the port on every network interface of the machine; use
  `-p 127.0.0.1:8080:8080` and a reverse proxy ([A.4](#4-put-it-on-the-internet)). Put more
  settings in `autoxide.env` (one `NAME=value` per line, no quotes).
- Update: pull the new image, upgrade with it (`autoxide upgrade`, see
  [Upgrading with one command](#upgrading-with-one-command): backup, migrations of the main database
  and of every tenant database, checks), replace the container. Mount a volume on
  `/var/lib/autoxide/backups` for the backup it takes first.

```bash
IMAGE=ghcr.io/thuongtamduy/autoxide:<new version>
docker pull $IMAGE
$RUN -v autoxide-backups:/var/lib/autoxide/backups $IMAGE upgrade
docker rm -f autoxide
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve
```

- Back up to a directory you mount (the image runs as user 10001, which must be able to write
  there), and restore into a new volume before starting the server:

```bash
mkdir -p backups && sudo chown 10001 backups
$RUN -v "$PWD/backups:/backups" $IMAGE backup "/backups/$(date +%F)"
# on the new machine, or with the volume removed:
$RUN -v "$PWD/backups:/backups" $IMAGE restore /backups/2026-11-11
```

Without the `chown`, the backup stops with `permission denied` and says which directory to
give to uid 10001. The command prints the absolute path of the backup when done. A backup written
to a path that is not mounted disappears with the container: inside a container, `backup` warns
on stderr when the target is not on a volume or bind mount (it still runs).

## Moving from SQLite to PostgreSQL

Create an empty PostgreSQL database, stop the server, and copy. The target gets every
migration first, then all data in one transaction:

```bash
sudo systemctl stop autoxide
cd /var/lib/autoxide
printf '%s' 'postgres://autoxide:<password>@db.example.com:5432/autoxide' \
  | sudo -u autoxide autoxide copy --to-stdin
```

Then set `DATABASE_URL` in `.env` to that URL and start the server. Files stay where
they are; to move them to S3 as well, take a backup, set the S3 settings, and restore
into a new database.

## Settings worth knowing

| Setting | What for |
| --- | --- |
| `DATABASE_URL` | `sqlite://data/autoxide.sqlite` (default) or `postgres://user:password@host:5432/db` |
| `AUTOXIDE_MODULES` | Which modules run: `official` (default), `core`, `all`, names to add, `-name` to leave out. Experimental modules must be named. See [MODULES.md](MODULES.md) |
| `AUTOXIDE_AUTH_TOKEN_SECRET` | Signs access tokens; recommended in production (without it a random key is made at start and tokens stop working after a restart), the same on every server |
| `AUTOXIDE_SECRET_KEY` | Signs short-lived tokens of every module, keys the hashes of visitors' IP addresses and of limiter keys, and encrypts stored secrets. **Required in production** — when `AUTOXIDE_HTTP_PUBLIC_URL` starts with `https://`, and with `AUTOXIDE_TENANCY_MODE=multi` — the server refuses to start without it. Make one with `openssl rand -base64 48`, set the same value on every server, and keep a copy apart from the database and its backups. Only a development server (no public URL, or an `http://` one) may leave it unset: one is then generated once and kept in the database, so anyone holding a database backup can open the secrets stored encrypted and work the IP blocks back out of the stored hashes |
| `AUTOXIDE_SECRET_KEY_PREVIOUS` | Old values of `AUTOXIDE_SECRET_KEY`, separated by commas, while rotating the key; remove them after `autoxide secrets reseal` |
| `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` | Old values of `AUTOXIDE_AUTH_TOKEN_SECRET`, separated by commas, while rotating it; only used to check tokens, remove after the access token lifetime |
| `AUTOXIDE_HTTP_CLIENT_IP_HEADER` | Behind a reverse proxy: the header with the client address |
| `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` | How many of your proxies a request passes (default `1`) |
| `AUTOXIDE_HTTP_TRUSTED_PROXIES` | Instead of a count: the addresses and ranges of your proxies, e.g. `10.0.0.0/8, 192.0.2.7` |
| `AUTOXIDE_HTTP_MAX_CONNECTIONS` | Most open connections at once, WebSockets included (default `4096`, `0`: no limit); over it new connections wait. Keep it below the open file limit (`ulimit -n`, often 1024; systemd `LimitNOFILE`, `docker run --ulimit nofile=…`) with some room for database connections and files — the server warns at startup when it is not. Your reverse proxy should still limit connections per client |
| `AUTOXIDE_HTTP_PUBLIC_URL` | The address the internet reaches the API at, e.g. `https://api.example.com`; needed for links back to the API in mail (newsletter unsubscribe) |
| `AUTOXIDE_HTTP_CORS_ORIGINS` | Web pages on other origins allowed to call the API; tenants' verified domains are allowed for their own tenant without being listed, see [Custom domains of tenants](#custom-domains-of-tenants) |
| `AUTOXIDE_HTTP_HSTS_SECONDS` | `Strict-Transport-Security` is **on by default in production**: when `AUTOXIDE_HTTP_PUBLIC_URL` starts with `https://`, every response carries `max-age=31536000` (one year) unless you set this. Set a number of seconds to change it, or `0` to turn HSTS off (for example while some clients still use plain HTTP to this host); `autoxide doctor` warns when the public URL is `https://` and HSTS is off. Without a public URL, or with an `http://` one (development), no HSTS is sent. Browsers ignore the header on plain HTTP, so terminate TLS in front of the API before you set an `https://` public URL. Every response already carries `nosniff`, `Referrer-Policy`, `X-Frame-Options` and a strict `Content-Security-Policy` (`AUTOXIDE_HTTP_SECURITY_HEADERS`, `AUTOXIDE_HTTP_REFERRER_POLICY`) |
| `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` | Send mail (password reset, email verification) |
| `AUTOXIDE_FILES_S3_BUCKET` and `AWS_…` | Store files in S3 or an S3-compatible service; also add a bucket lifecycle rule that aborts incomplete multipart uploads after a day |
| `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL` | Link mails to your own pages |
| `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` | Turn on passkey sign-in for your domain |
| `AUTOXIDE_HTTP_DRAIN_SECONDS` | Behind a load balancer: how long to keep serving while `/health/ready` says `503` on shutdown, see [below](#updating-without-dropping-requests) |
| `AUTOXIDE_PROCESS_ROLE` | `api` / `worker` to run the API and background work in separate processes |
| `AUTOXIDE_HTTP_COMPRESSION` | `true` (default): compress JSON and text with gzip or brotli; `false` when a reverse proxy or CDN in front already compresses |
| `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` | How long a CDN may keep a public read (default `60`), see [A CDN in front of Autoxide](#a-cdn-in-front-of-autoxide) |
| `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` | Several tenants: requests one tenant may make per minute, all its users and API keys together (default `0`, off), so a busy tenant cannot slow the others; over it, 429 `tenant_rate_limited` with `Retry-After`. A plan's limit `kernel.api_rate_per_minute` replaces it for that tenant (in a plan `0` blocks every request; here `0` means off). Only signed-in callers are counted, against the tenant they act in (their own, or one that delegated work to them): requests without a valid credential (public pages, inbound webhooks), platform staff operating in a tenant and support access only meet the per-address limit, so nobody can use up a tenant's budget from outside. A write batch counts once. With `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` a small burst means nearly one database write per request: prefer `memory` for low levels on a single server |
| `AUTOXIDE_HTTP_METRICS` | Prometheus metrics at `/metrics`, which has no authentication. Add `AUTOXIDE_HTTP_METRICS_ADDRESS` (e.g. `127.0.0.1:9090`) to serve it on its own port, away from the API; without it, `/metrics` is on the API port: block it in your reverse proxy (Caddy: `respond /metrics 404`) and scrape it from the machine itself |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Send traces to an OpenTelemetry collector (OTLP/HTTP, `http://` only: run the collector next to the server) |
| `AUTOXIDE_OTEL_METRICS`, `AUTOXIDE_OTEL_LOGS` | `true`: also send metrics, logs to that collector (default `false`). Prometheus `/metrics` and logs on stderr stay as configured; exported logs carry the trace and span id. `OTEL_METRIC_EXPORT_INTERVAL` sets the metric export period in milliseconds (default `60000`) |

Check the configuration without starting anything: `autoxide config`. It lists every
setting with its value (secrets hidden) and reports every problem at once.

## Mail that bounces

When the receiving server refuses the recipient address itself for good while a mail is being sent
— SMTP `5xx` with enhanced status `5.1.1` (no such mailbox), `5.1.2` (no such domain), `5.1.3` (bad
address), `5.1.6` (mailbox moved) or `5.1.10` (the domain takes no mail) — the address gets a bounce
record in its tenant. Errors of the sending side (`5.1.7`, `5.1.8`, a wrong sender address or a
blocked SMTP account), a disabled mailbox (`5.2.1`), a full mailbox (`5.2.2`), a message too big
(`5.2.3`), or a reply without an enhanced status are
not counted, so a sending misconfiguration never suppresses recipients. Bounces count towards
suppression at most once per 24 hours: after `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` (default 3) counted
bounces the address is **suppressed** for that tenant only: new mail to it — password resets
included — is not sent, and each skipped mail is counted on the record with its source (e.g.
`auth.password_reset`), so "why did this person get no mail" has an answer. The API still answers
as if the mail was sent, so nobody learns which addresses are suppressed.

A tenant's administrator (or platform staff entering the tenant):

- `GET /api/v1/mail/bounces?email=ada@example.com` — did mail to this address bounce, how often,
  the last SMTP code, whether it is suppressed (`mail.bounces.read`);
- `GET /api/v1/mail/bounces/stats` — addresses, suppressed, bounced and skipped in 30 days;
- `POST /api/v1/mail/bounces/{id}/release` — mail it again once the address works
  (`mail.bounces.manage`); a user who changes to another address is mailed at once;
- `DELETE /api/v1/mail/bounces/{id}` — erase the record (a data subject's request).

Records are deleted `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` (default 365) after the last bounce or
skipped mail. Metrics: `mail_bounces_total{kind}`, `mail_suppressed_total`,
`mail_skipped_suppressed_total`. Bounces that arrive later as a delivery report (DSN), and
bounce webhooks of mail providers, are not read yet; the newsletter keeps its own suppression list
(`POST /api/v1/newsletter/bounces`).

## A CDN in front of Autoxide

Public reads of a website (`/api/v1/content/public/…`, `/api/v1/catalog/public/…`) answer with
`Cache-Control: public, max-age=0, s-maxage=60, stale-while-revalidate=300`, an `ETag` and
`Vary: Accept-Language, Accept-Encoding, Origin, autoxide-tenant`. A CDN (Cloudflare, CloudFront, Fastly…) keeps
such a response for `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` seconds (default `60`; `0` makes it ask every time);
browsers always ask again and get `304 Not Modified` when nothing changed. A changed post reaches visitors
within that many seconds. Media files with `?v=` in the address never change and are kept for a year
(`immutable`).

Autoxide never lets a shared cache keep anything personal: a request with `Authorization` or a cookie gets
`private` (or `no-store`), and draft previews get `no-store`; writes are never cached. Set the CDN to:

- **respect the origin's cache headers** (Cloudflare: Cache Rules → "Use cache-control header if present";
  CloudFront: a cache policy with minimum TTL `0`, honouring `Cache-Control`);
- **never cache a request that has `Authorization`** — Cloudflare and CloudFront skip it by default when the
  origin says `private`; check that no rule overrides it;
- include the **host** in the cache key (it chooses the tenant) and forward `Accept-Language`, `Origin` and
  the `autoxide-tenant` header if your websites send it;
- not compress again if it already does — then set `AUTOXIDE_HTTP_COMPRESSION=false`.

## Settings and state of each tenant

With several tenants (`AUTOXIDE_TENANCY_MODE=multi`), the settings above apply to every tenant.
Some behaviour of the modules can also be set per tenant, replacing the server's value for that
tenant only:

| Tenant setting | Replaces |
| --- | --- |
| `kernel.public_url` | `AUTOXIDE_HTTP_PUBLIC_URL` in links sent by mail |
| `mail.connection.smtp.url`, `mail.connection.smtp.from` | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` |
| `ai.connection.text.api_key`, `ai.connection.text.model` | the key and model of the server's AI provider (`AUTOXIDE_AI_API_KEY`, `AUTOXIDE_AI_MODEL`) |
| `comments.banned_words`, `comments.suspect_words`, `comments.max_links`, `comments.guest_moderation`, `comments.user_moderation` | the same `AUTOXIDE_COMMENTS_…` settings ([comments](COMMENTS.md#per-tenant)) |
| `forms.retention_days` | `AUTOXIDE_FORMS_RETENTION_DAYS` ([forms](FORMS.md#settings)) |
| `content.locales`, `content.default_locale` | `AUTOXIDE_CONTENT_LOCALES`, `AUTOXIDE_CONTENT_DEFAULT_LOCALE` ([content](CONTENT.md#languages)) |
| `media.alt_locales` | `AUTOXIDE_MEDIA_ALT_LOCALES` ([media](MEDIA.md)) |
| `content.embed_hosts` | `AUTOXIDE_CONTENT_EMBED_HOSTS` |
| `analytics.allowed_hosts` | `AUTOXIDE_ANALYTICS_ALLOWED_HOSTS` (the tenant's verified domains are always accepted) |
| `catalog.locales` | `AUTOXIDE_CATALOG_LOCALES` |
| `menus.locales`, `menus.default_locale` | `AUTOXIDE_MENUS_LOCALES`, `AUTOXIDE_MENUS_DEFAULT_LOCALE` |
| `auth.passkey_rp_id` | `AUTOXIDE_AUTH_PASSKEY_RP_ID` (only one of the tenant's own verified domains; checked when set and at every use — if the domain is lost or moves to another tenant, the server's setting applies again and passkeys registered on it stop working) |
| `newsletter.postal_address` | `AUTOXIDE_NEWSLETTER_POSTAL_ADDRESS`; when unset, the owner's name and address in the tenant's legal profile (module `compliance`) come first |
| `<module>.link.<page>` (group `link`, see below) | the `AUTOXIDE_…_URL` page addresses in mail: `auth.link.password_reset`, `auth.link.email_verification`, `auth.link.invitation`, `auth.link.login`, `auth.link.email_change_report`, `support.link.guest_ticket`, `compliance.link.case_tracking`, `inventory.link.restock_confirm`, `notifications.link.unsubscribe`, `comments.link.verify`, `comments.link.unsubscribe`, `newsletter.link.confirm`, `newsletter.link.preferences` |

`GET /api/v1/kernel/settings` lists them with what the current tenant set. A tenant's
administrator (permission `kernel.settings.manage`) sets one with
`PUT /api/v1/kernel/settings/{name}` and `{"value": "…"}`, and removes it (back to the server's
value) with `DELETE`. Platform staff do the same for any tenant under
`/api/v1/kernel/tenants/{id}/settings` (`kernel.tenants.read` to list, `kernel.tenants.manage` to
change). Values are checked when they are set; secret ones are stored encrypted and never shown
again. Other servers use a new value within `AUTOXIDE_TENANCY_CACHE_SECONDS`.

Settings that connect a tenant to a partner service (its mail server, its AI provider account…)
are in the group `connection` and are named `<module>.connection.<kind>.<field>`:
`GET /api/v1/kernel/settings?group=connection` lists only those, which is what a "partner
connections" screen needs. Every setting in the list carries its `group` (`null` when it has
none).

### Links in mail, per tenant

Mail sent for a tenant links to pages of that tenant's website or app. Two layers, the second wins:

1. `kernel.public_url` (e.g. `https://shop.example`) replaces the scheme and host of every page
   address the server has (`AUTOXIDE_AUTH_PASSWORD_RESET_URL`…), keeping its path.
2. A link setting (group `link`, `GET /api/v1/kernel/settings?group=link`) gives the whole page
   address of one link, path included, for a site whose pages are not where the server's are —
   e.g. `auth.link.password_reset` = `https://shop.example/dat-lai-mat-khau?token={token}`. A
   tenant can also turn on a mail link the server has no address for.

Both `kernel.public_url` and a link setting point mail at a host, so the host is checked
:

- **Several tenants** (`AUTOXIDE_TENANCY_MODE=multi`): the address must be `https://`, on the default
  port, on a domain the tenant has **verified** right now (see "Custom domains of tenants") or on the
  platform's own host (`AUTOXIDE_HTTP_PUBLIC_URL`). A domain that is pending (also after a failed
  re-verification or after adding a revoked domain again), failed its DNS recheck, revoked, never
  added, or verified by another tenant is refused: `PUT` answers `422`
  (`kernel.public_url_not_allowed`, `kernel.link_host_not_allowed`). **Verify the domain before
  setting `kernel.public_url`.**
- **One tenant** (the default mode, no domain list): a link setting must be on the platform's host
  or on the address of `kernel.public_url`; a new `kernel.public_url` must be `https://` except on
  `localhost` or `127.0.0.1`.

A link setting also needs every placeholder its description names (`{token}`, `{id}`…), no user
name and no placeholder in the host part (`kernel.link_placeholder_missing`,
`kernel.link_template_invalid`). Hosts are checked again every time a mail is sent: when a domain is
revoked, fails its DNS recheck or moves to another tenant, mail falls back to the server's address
(with a warning in the log) — at once on the server that saw the change, within
`AUTOXIDE_TENANCY_CACHE_SECONDS` (default 10 seconds) on the others. A value stored before these
rules that does not meet them is kept but not used; `GET /api/v1/kernel/settings` shows it with
`problem: kernel.public_url_unverified` or `kernel.link_unverified`, and it works again once the
domain is verified.

A tenant can be stopped in two ways, independent of each other:

- **Suspended** — `autoxide tenant suspend <tenant>` (back with `resume`), or `PATCH
  /api/v1/kernel/tenants/{id}` with `{"status": "suspended"}`: every request to the tenant, reads
  included, answers `403 tenant_suspended`, and its domains get no new certificates.
- **Read-only** — `autoxide tenant read-only <tenant>` (back with `writable`), or `{"read_only":
  true}`: reads work, its users can still sign in, reset their password, export their data and use
  the links in mails (confirm an address, unsubscribe); every other change answers `403
  tenant_read_only`, and so do MCP tools that are not read-only. Use it, for example, while a
  customer has not paid.

Background jobs and events of either kind of tenant keep running: they finish work that was
accepted before, and deletions after the retention times keep happening. The platform tenant can
be neither suspended nor read-only.

`GET /api/v1/kernel/tenants` (platform staff) takes filters for a control panel — `status`,
`read_only`, `placement_kind`, `schema_state`, and `subscription_status` / `near_limit`, which
match no tenant until the plans module (subscriptions and limits) is installed — and
`expand=placement` to get each tenant's placement in the same answer.

## Custom domains of tenants

With several tenants (`AUTOXIDE_TENANCY_MODE=multi`), each tenant can serve its site on its own
domain, such as `shop.example`: a request to a verified domain reaches that tenant without the
`Autoxide-Tenant` header. An installation with one tenant does not need this: its domain is the
platform's.

1. An administrator of the tenant (permission `kernel.domains.manage`) adds the domain:

   ```bash
   curl -X POST https://api.example.com/api/v1/kernel/domains \
     -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" -H 'Content-Type: application/json' \
     -d '{"domain": "shop.example"}'
   ```

   The answer has `"status": "pending"` and a `record` to create at the domain's DNS provider: a
   TXT record named `_autoxide-challenge.shop.example` with the value `autoxide-verify=…`.
2. At the DNS provider, create that TXT record and point the domain itself at your server (an
   `A` / `AAAA` record, or a `CNAME` to the platform's domain).
3. Verify: `POST /api/v1/kernel/domains/{id}/verify` looks the record up at once and answers
   `verified`, or still `pending` with the reason in `check_error`. Pending domains are also
   checked every 10 minutes; one not verified within 7 days becomes `failed` (fix the record,
   then verify it again). `DELETE /api/v1/kernel/domains/{id}` removes a domain.
4. Keep the TXT record. A verified domain is checked again once a day: when the record is missing
   at 3 checks in a row, the domain becomes `failed` (event `kernel.domain_failed`) and requests
   to it no longer reach the tenant. `failed_checks` counts the misses; one check that finds the
   record (or `POST …/verify` after fixing it) resets it to 0. A DNS server that does not answer
   does not count as a miss.

The platform's own domain (the host of `AUTOXIDE_HTTP_PUBLIC_URL`), IP addresses and `localhost`
are refused. A domain belongs to one tenant at a time: another tenant can claim it only after it
was removed or failed.

A domain can belong to one node of the tenant's organization tree — a store with its own site,
for example: `PATCH /api/v1/kernel/domains/{id}` with `{"org_id": "<id of the node>"}` attaches
it, `{"org_id": null}` detaches it (the domain then stands for the tenant as a whole). The node
must be one of the tenant's own; while no installed module keeps an organization tree, only
`null` is accepted. Attaching does not change the domain's status or its DNS record; a removed
domain answers `409 tenant_domain_revoked`. Each change records the event
`kernel.domain_updated`.

**Browser calls (CORS).** A page served at `https://<domain>` of a verified domain may call the
API from the browser without adding it to `AUTOXIDE_HTTP_CORS_ORIGINS` and without a restart —
but only for its own tenant: a request from that page whose token, `Autoxide-Tenant` header or
`Host` points at another tenant answers `403 tenant_origin_mismatch`, and a refresh token or
email link of another tenant counts as wrong in any request from that page, however the request
names its tenant; outside such pages a token names its own tenant as before. This is extra
protection inside browsers, not a security boundary: tokens are sent in a header, never as cookies, so a page can only use secrets
it already holds, and a program outside a browser sends any `Origin` it likes, or none. Only the exact origin
`https://<domain>` counts (no `http`, no port, no other subdomain); give a second front end, such
as `admin.shop.example`, its own verified domain. Origins in `AUTOXIDE_HTTP_CORS_ORIGINS` (your
platform's own front ends, `http://localhost:5173` while developing) may call for any tenant: a
shared sign-up or sign-in form of the platform that you place on a tenant's domain needs that
origin listed there too. A
removed or failed domain loses the right at once on the server that changed it and within
`AUTOXIDE_TENANCY_CACHE_SECONDS` (default 10 s) on the others.

**TLS certificates.** Let Caddy get a certificate when the first visitor of a domain arrives
(on-demand TLS), after asking Autoxide whether the domain is allowed:
`GET /api/v1/kernel/domains/allowed?domain=…` answers `200` only for a verified domain of an
active tenant, so nobody can make your server request certificates for names you do not serve.

```text
{
    on_demand_tls {
        ask http://127.0.0.1:8080/api/v1/kernel/domains/allowed
    }
}

api.example.com {
    reverse_proxy 127.0.0.1:8080
}

https:// {
    tls {
        on_demand
    }
    reverse_proxy 127.0.0.1:8080
}
```

Caddy's `reverse_proxy` passes the original `Host` header on, and that is how Autoxide tells the
tenant. When another proxy in front rewrites `Host`, it must send the visitor's domain in
`X-Forwarded-Host` (or `Forwarded: host=…`), and its addresses must be listed in
`AUTOXIDE_HTTP_TRUSTED_PROXIES`: Autoxide reads those headers only from trusted proxies. The
`ask` endpoint counts toward the per-address rate limit like any other; Caddy asks once per new
certificate. Verifying, removing a domain or suspending its tenant reaches every server within
`AUTOXIDE_TENANCY_CACHE_SECONDS` (default `10`).

## Accounts of a tenant: staff, customers, delegation

Each tenant has two kinds of accounts. **Staff** (`realm: staff`, the default) work with roles and
permissions. **Customers** (`realm: customer`) are the accounts of the tenant's shop: they sign in,
have no permission, and are separate from staff even with the same email. Customers register with
`POST /api/v1/auth/registrations` and sign in with `POST /api/v1/auth/login`, both with
`"realm": "customer"`; a tenant closes customer sign-up with the organization setting
`auth.customer_registration` (`false`). Staff manage them with `GET /api/v1/auth/customers` and
`PATCH /api/v1/auth/customers/{id}` (permissions `auth.customers.read`, `auth.customers.manage`).

**Sign-in policy per tenant.** Organization settings at a tenant's root unit (`PUT
/api/v1/organizations/units/{id}/settings/{key}`) let a tenant decide for itself, within the server's
limits:

| Setting | Effect |
| ------- | ------ |
| `auth.staff_registration` | `true` / `false`: anyone may create their own staff account (`POST /api/v1/auth/registrations`, or a first sign-in with a provider that allows sign-up). Unset: `AUTOXIDE_AUTH_SELF_REGISTRATION` |
| `auth.password_min_length` | 15 to 128: shortest new password. Only raises the server's minimum of 15 |
| `auth.session_days` | 1 to 365: lifetime of each refresh token. Only shortens `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`; a longer value is ignored |
| `auth.totp_issuer` | Name shown in authenticator apps (no `:`), instead of `AUTOXIDE_AUTH_TOTP_ISSUER` |

**Password rules** (NIST SP 800-63B-4). A new password — at sign-up, when an administrator or
`autoxide user create` sets one, on change, reset and when accepting an invitation — must be 15 to 128
characters and must not be on the list of common or breached passwords that ships inside the binary
(about 56,000 entries of 15 characters or more; checked offline, case-insensitively, nothing leaves
the server). This includes `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`: a password that breaks the rules stops
`autoxide serve` at startup. A refused password gets `422` with field code `common_password`. There are no rules about digits or symbols,
and passwords never expire. Existing passwords keep working: the rules apply when a password is set.

**Inviting staff.** Instead of creating accounts with passwords, invite people:
`POST /api/v1/auth/invitations` with an `email`, the `role_ids` and the unit (`org_id`) they get
(permission `auth.invitations.manage`; you cannot invite with roles whose permissions you lack),
or from the command line:

```bash
autoxide user invite --email new.colleague@example.com --role editor
```

The mail carries a one-time link to `AUTOXIDE_AUTH_INVITATION_URL` (a page of your interface with
`{token}`; unset: the mail carries the token), valid `AUTOXIDE_AUTH_INVITATION_DAYS` days (7).
Accepting creates the account (or, when the email already has one, adds the roles after the person
signs in). **Signing in with a link** (no password) is off by default; turn it on with
`AUTOXIDE_AUTH_LOGIN_LINK=true` and set `AUTOXIDE_AUTH_LOGIN_LINK_URL` to your interface's page.
**Signing in with Google, Microsoft, GitHub or OpenID Connect** is off by default; turn it on with
`AUTOXIDE_AUTH_OIDC=true`. Each tenant registers its application at the provider and adds it with
`POST /api/v1/auth/oidc-providers` ([`docs/guides/oidc.md`](guides/oidc.md)); client secrets are
stored encrypted with `AUTOXIDE_SECRET_KEY`. The server calls providers only on public addresses;
keep `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS=false` in production, and let the server reach the
providers over HTTPS (outbound port 443).
Links and invitations need working mail (`AUTOXIDE_MAIL_SMTP_URL`) and a running worker. The organization tree of
a tenant is at most `AUTOXIDE_ORGANIZATIONS_MAX_DEPTH` levels deep (8 by default). Import the list of
administrative units once, for checking addresses: `autoxide task address.import`
([`docs/ADDRESS.md`](ADDRESS.md)).

**Platform staff and a tenant's data.** Platform staff (accounts of the platform tenant) never
enter a tenant's data just because of their role: someone with `auth.support.grant` grants one
staff member time-limited access with `POST /api/v1/auth/support-grants` (`tenant_id`,
`staff_user_id`, a platform `role_id`, `basis` `support` or `legal_request` with its document
number, a `reason`, at most `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` hours, 8 by default). The
tenant sees every grant, its first use and every change made (`GET /api/v1/auth/support-access`),
can revoke a running `support` grant (`DELETE /api/v1/auth/support-access/{id}`), and can turn
support access off with the setting `auth.support_access` (then only `legal_request` grants work).

In a chain of tenants (a tenant with `parent_id`), the parent can let holders of one of its roles
work in a child: `POST /api/v1/auth/delegations` with `child_tenant_id`, `role_id`, optional
`org_id` (a unit of the child) and `expires_at`, and a `reason` (permission
`auth.delegations.manage`). Those people keep their own sign-in and add the header
`Autoxide-Tenant: <child id>`; `GET /api/v1/auth/me/tenants` lists where they can go. Every change
they make in the child is recorded with the delegation as the way in (`actor_access` in the
child's events and audit log); revoking (`DELETE /api/v1/auth/delegations/{id}`) takes effect at
their next request. The child sees what it received with
`GET /api/v1/auth/delegations?direction=incoming`.

## Moving a tenant to another database

With several tenants, each tenant's data lives on a *placement*: `main` (the database of
`DATABASE_URL`, shared by many tenants) or another database added with `autoxide placement add`.
Move a tenant to give a growing customer a database of its own, or to bring it back:

1. Add the target and apply the migrations to it:

   ```bash
   printf '%s' 'postgres://autoxide:<password>@db2.example.com:5432/acme' \
     | autoxide placement add acme-db --kind dedicated --url -
   autoxide migrate up --all
   ```

   Platform staff can also migrate the placements from the API, without a shell on the server:
   `POST /api/v1/kernel/placements/migrations` with `{"dry_run": true}` lists what would run;
   without `dry_run` it starts a run in the background (follow it with
   `GET /api/v1/kernel/placements/migrations/{id}`). `main` is always migrated by
   `autoxide migrate up` before the server starts.

2. Try it first. A dry run changes nothing:

   ```bash
   autoxide tenant move acme --to acme-db --dry-run
   ```

   It lists the rows of the tenant that would be copied, per table, and everything that blocks
   the move: migrations not applied on one side, a target that is the same database as the
   source, a tenant that is not active, another move of the tenant. The platform tenant
   (`default`) always stays on `main`.

3. Move, in a maintenance window:

   ```bash
   autoxide tenant move acme --to acme-db
   ```

   From the start, the tenant answers `503 tenant_maintenance` with `Retry-After`; other tenants
   are not affected. The command waits until every server has seen the move
   (`AUTOXIDE_TENANCY_CACHE_SECONDS`) and requests in progress are done
   (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`), and until jobs and events of the tenant already
   being run have finished. Then it copies every row of the tenant, queued jobs and undelivered
   events included, in one transaction; compares the row counts of every table; switches the
   tenant to the new placement (it works again from there); and deletes the old copy. SQLite and
   PostgreSQL can be mixed in either direction. Files (under `tenants/<id>/`) stay where they are
   when both placements use the same file storage; when the target has its own storage (below),
   they are copied there before the rows and deleted from the old storage at the end. The dry run
   shows how many files would be copied.

`--keep-source` keeps the old copy as a backup instead of deleting it (its queued jobs and events
are deleted, so nothing runs twice; its files stay too). Nothing uses it; delete it once you are
satisfied:

```bash
autoxide tenant purge-copy acme --placement main
```

Over the API, platform staff with `kernel.tenants.move` call
`POST /api/v1/kernel/tenants/{id}/move` with `{"to": "acme-db"}`: that is a dry run. Add
`"dry_run": false` to start the move as a background job, and follow it at the `Location` of the
answer (`GET /api/v1/kernel/tenants/{id}/moves/{move_id}`); the MCP tool is `kernel.move_tenant`.
A job may run for about four minutes: move large tenants (the dry run shows the row count) with
the command, which has no time limit.

**A placement's own file storage.** By default every tenant's files are kept in the storage of
the `files` module settings (`AUTOXIDE_FILES_DIR` or `AUTOXIDE_FILES_S3_BUCKET`), under
`tenants/<id>/`. Give a placement — typically a `dedicated` one — its own bucket or directory, so
a customer's files live apart too:

```bash
printf '%s' "$SECRET_ACCESS_KEY" | autoxide placement storage acme-db \
  --s3-bucket acme-files --s3-region eu-west-1 \
  --s3-endpoint https://<account>.r2.cloudflarestorage.com \
  --s3-access-key-id "$ACCESS_KEY_ID" --s3-secret-access-key -
# or a directory on the server:
autoxide placement storage acme-db --dir /var/lib/autoxide/files-acme
```

The settings are stored encrypted with `AUTOXIDE_SECRET_KEY`; `autoxide placement list` and
`GET /api/v1/kernel/placements` show the bucket or directory, never the keys. The bucket must
exist; a wrong key shows up at the first upload. Set the storage while the placement has no
tenants, then move tenants onto it: the move copies their files. Changing it later is refused
(their files are in the old storage), except with `--force` when the new storage already holds
the same files — for example a new access key for the same bucket. `--clear` sends the files of
new uploads back to the shared storage (same rule). Every server must run the `files` module.

**When a move stops half-way** (the process dies, a database cannot be reached, row counts
differ), nothing is lost. Before the switch the tenant keeps answering `503` on its old placement;
after it, the tenant works from the new placement and only the old copy waits to be deleted.

- Run the same `autoxide tenant move acme --to acme-db` again: it resumes where it stopped
  (before the switch it deletes the rows it had copied to the target and copies again).
- Or, before the switch, give up: `autoxide tenant move acme --abort` deletes what was copied and
  makes the tenant active again on its old placement.
- `GET /api/v1/kernel/tenants/{id}/moves/{move_id}` shows the `state` of the move and the `error`
  that stopped it. A move started over the API is retried by its job; starting another run while
  one is running answers `tenant_move_running`.

**Data residency.** Record where each placement's servers are with `autoxide placement country
<name> VN` (`-` for unknown; `autoxide placement list` shows it). A tenant that must keep its data in
one country (set by platform staff with `PUT /api/v1/compliance/residency`) cannot move to a placement
in another country or of unknown country: the move answers `tenant_residency_violation`. See
[COMPLIANCE.md](COMPLIANCE.md#data-residency).

## Splitting a branch into its own tenant, and merging tenants

A tenant's organization tree can outgrow it: a region becomes a company of its own, or a shop that
had its own tenant joins a chain. Platform staff split a branch into a new tenant on another
database, or merge a tenant into another one under one of its units. Every row keeps its id, so
splitting and merging back gives the original data again.

```bash
# Split unit <north> of `acme` into the tenant `acme-north` on placement `acme-north-db`.
autoxide tenant split acme --org <north> --slug acme-north --name "Acme North" \
  --placement acme-north-db --reason "Contract 2026-11: the region becomes its own company" --dry-run
# Merge `acme-north` back into `acme` under unit <root-or-other-unit>.
autoxide tenant merge acme-north --into acme --under-org <unit> --reason "…" --dry-run
```

- **Dry run first.** It lists, for every table, the rows that move, are copied, stay, or must run
  first (queued events and due jobs), what blocks (a tenant that is not active, another split, merge
  or move in progress, migrations missing, a target that is the same database), and the
  **conflicts**: rows that point across the boundary (a row that goes refers to a row that stays,
  or the other way) and unique values the receiving tenant already has (two pages with the same
  slug). Fix them, then run the same command without `--dry-run`.
- **Two databases.** The target placement must be another database than the source tenant's. To
  split into the shared database, or to merge two tenants of the same database, move one of them
  first (`autoxide tenant move`).
- **What happens.** The tenant (both tenants when merging) answers `503 tenant_maintenance`; its
  queued events and due jobs run first (`AUTOXIDE_RELOCATION_DRAIN_SECONDS`, default 300; of a module
  turned off, only its retention jobs: its other jobs and its events never run while it is off, so they
  are marked failed and the plan warns about them). Then the
  rows are copied in one transaction on the target, keeping their ids; the new tenant gets the id
  of the branch's root unit, which becomes its root. Rows are checked, the tenants switch in one
  transaction (domains attached to units of the branch go with it; a merged tenant becomes
  `merged`), and the rows that left are deleted from the source. Files of what moved are copied
  under the new tenant's prefix. The audit log of what moved is written again into the target's
  hash chain; the source keeps its own chain untouched. Ledger books move with their unit, and their
  seal chain still verifies. The report store of the tree follows (`reporting.rehome`).
- **What stays.** Each module declares how its tables move (`Manifest::relocation`): personal data of
  the tenant (subscribers, consents, identity checks, comments) stays with the source when
  splitting and moves when merging; staff accounts with a role in the branch are copied (they sign in
  again); roles and similar settings are copied; subscriptions, sessions and counters stay.
- **Legal basis.** Moving data between two tenants can transfer personal data between two
  controllers; `--reason` is required and kept with the run and in the audit log.
- **Resume.** If it stops half-way, run `autoxide tenant split --resume <id>` (or `merge`); every
  step can run again. `autoxide tenant relocation-status <id>` shows the state and the error.

Over the API, platform staff with `kernel.tenants.relocate` call `POST /api/v1/kernel/relocations`
(`{"kind": "split", "tenant": "acme", "org_id": "…", "slug": "…", "name": "…", "placement": "…",
"reason": "…"}`): that is a dry run; add `"dry_run": false` to run it as a background job and follow
it at `GET /api/v1/kernel/relocations/{id}`. A tenant cannot split or merge itself: its
administrators (`kernel.relocations.request`) send a request with
`POST /api/v1/kernel/tenant/relocation-requests`, which lands in the work inbox of the platform staff,
who run it with `"request_id"`.

### Rows attached to a unit outside the tree

Rows written before a unit had to exist in the tenant's tree (earlier versions let a caller with a
tenant-wide grant name any unit id) still show in that caller's lists, but opening, changing or
deleting one answers 403 / 404. List them, then attach them to a real unit (the tenant's root has
the tenant's id):

```sh
autoxide tenant stray-units acme
autoxide tenant stray-units acme --attach-to <unit-id> --table notes_note --table content_entries
```

The list covers every table whose rows name a unit (the same tables a split moves by unit), except tables
where the unit decides what someone may do (memberships, API key fences, invitations, delegations, automation
rules): re-attaching those would grant access, so fix them through the module's own API. Name each table to
fix with `--table`: a unit can mean more than a label (a promotion, a bank account, a tax profile, a ledger
book) — fix those through their module's API, where the change is checked and recorded. The target unit must
be open to changes, and the tenant active or suspended. Attaching
runs one transaction per table; if a table refuses (the unit is part of a unique key and the target
unit already has its row), the command names it: fix those rows by hand, then run it again.

## Personal data breaches

When personal data may have leaked (a stolen backup, an exposed database, a wrong mail sent), the report
to the authority is due **72 hours after detection** in Vietnam. Record the breach in the API at once
(`POST /api/v1/compliance/incidents`), set the tenant policy `incident.alert_emails` so reminders reach
people, and follow the runbook in [COMPLIANCE.md](COMPLIANCE.md#personal-data-breaches-the-72-hour-runbook).
`autoxide doctor` warns when a breach is past its deadline.

## Running several servers

With PostgreSQL, run as many `app` processes as you need behind the reverse proxy: they
share nothing but the database (and S3 for files), and background jobs are claimed so
that each runs once. Set the same `AUTOXIDE_AUTH_TOKEN_SECRET` everywhere. To scale the
API and the background work separately, run some processes with
`AUTOXIDE_PROCESS_ROLE=api` and at least one with `worker`. SQLite allows one server
process. How much one server carries, how many tenants fit and what is tested with several
servers: [`CAPACITY.md`](CAPACITY.md).

Limits are counted per process by default: with N servers a client address or an API key gets
up to N times its limit. To share the limit per API key between servers, set
`AUTOXIDE_HTTP_RATE_LIMIT_STORE=database`: every server counts in the database, taking requests
in small lots (a quarter of `AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST`), so a key gets at most one
lot per server more than its limit each minute. The limit per address stays per process.

### Reads through a read-only role

`DATABASE_READ_URL` (PostgreSQL only) sends reads to another connection: a read replica, or the primary itself.
Autoxide already opens every read connection read-only (`default_transaction_read_only`), but that is a session
setting: make the database itself refuse writes by connecting the read side as a role that cannot write. Run on
the primary, as the owner of the database (`autoxide` here); a streaming replica copies the role:

```sql
CREATE ROLE autoxide_read WITH LOGIN PASSWORD 'choose-another-long-password';
ALTER ROLE autoxide_read SET default_transaction_read_only = on;
GRANT CONNECT ON DATABASE autoxide TO autoxide_read;
GRANT USAGE ON SCHEMA public TO autoxide_read;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO autoxide_read;
-- Tables that later migrations create (they run as `autoxide`):
ALTER DEFAULT PRIVILEGES FOR ROLE autoxide IN SCHEMA public GRANT SELECT ON TABLES TO autoxide_read;
-- No temporary tables either: every role gets TEMPORARY through PUBLIC by default.
REVOKE TEMPORARY ON DATABASE autoxide FROM PUBLIC;
GRANT TEMPORARY ON DATABASE autoxide TO autoxide;
```

Then set `DATABASE_READ_URL=postgres://autoxide_read:…@<replica or primary>:5432/autoxide` and keep
`DATABASE_URL` on the owner role (migrations and writes need it). `autoxide doctor` checks both connections. If a
read fails with `permission denied for table …`, a table was created by another role: rerun the `GRANT SELECT ON ALL
TABLES` line.

## Kubernetes

[`deploy/kubernetes/autoxide.yaml`](../deploy/kubernetes/autoxide.yaml) is a minimal, commented
example: an upgrade `Job`, a `Deployment` of two pods, a `Service` and an `Ingress` with HTTPS. It
follows the rules of [Running several servers](#running-several-servers):

- PostgreSQL runs outside the cluster file (a managed database or your own operator); SQLite allows
  one process and does not fit here.
- Files go to S3 (`AUTOXIDE_FILES_S3_BUCKET`) and mail to SMTP (`AUTOXIDE_MAIL_SMTP_URL`): pods keep
  nothing on disk, so any pod can be replaced.
- Secrets (`DATABASE_URL`, `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_SECRET_KEY`, the S3 keys, the SMTP
  URL) live in a Kubernetes `Secret` you create with `kubectl create secret`, never in the file.
- `autoxide upgrade` runs once per release in the `Job`; pods refuse to start while a migration is
  pending, so the old pods keep serving until the `Job` has finished. Pods keep nothing on disk, so
  the Job relies on the scheduled backups in S3 (`--backup recent --backup-max-age-hours 30`): it
  refuses to migrate unless each database has a good backup from the last 30 hours.
- `readinessProbe` on `/health/ready`, `livenessProbe` on `/health/live`, a drain of 15 seconds and
  `terminationGracePeriodSeconds: 50` give rolling updates without dropped requests (see
  [Updating without dropping requests](#updating-without-dropping-requests)).
- `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` shares the per-key limit between pods, and
  `AUTOXIDE_HTTP_CLIENT_IP_HEADER` with one trusted proxy reads the client's address that the
  ingress controller passes on.
- The pods run as the image's non-root user (`10001`) without extra privileges.

The commands to create the secret, apply the file and update are at the top of the file. To split
the API from the background work, copy the `Deployment` into a second one with
`AUTOXIDE_PROCESS_ROLE=worker` (no `Service`, at least one pod) and set `AUTOXIDE_PROCESS_ROLE=api`
on the first.

## Uploads straight to S3

With files on S3, clients can upload large files straight to the bucket
(`POST /api/v1/files/uploads`, guide: [`docs/guides/direct-uploads.md`](guides/direct-uploads.md)).
Browsers need the bucket to allow it (CORS). On Amazon S3, for example:

```json
[{"AllowedOrigins": ["https://admin.example.com"], "AllowedMethods": ["PUT"],
  "AllowedHeaders": ["content-type", "x-amz-checksum-sha256"], "MaxAgeSeconds": 3600}]
```

The server checks every completed upload by reading it back (size and SHA-256), because not every
S3-compatible service checks the signed checksum; raise `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`
if you allow very large files. Abandoned uploads are removed by an hourly job.

### Updating without dropping requests

When a server is told to stop (`SIGTERM`, as Docker, systemd and Kubernetes send), it
goes through two phases:

1. **Drain** for `AUTOXIDE_HTTP_DRAIN_SECONDS` (default `0`): it keeps handling every
   request, but `/health/ready` answers `503` with code `shutting_down`, so your load
   balancer stops sending it new requests. `/health/live` stays `200`: the process must
   not be restarted.
2. **Stop**: it stops accepting connections and gives requests in progress up to
   `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` (default `30`) to finish.

For a rolling update behind a load balancer:

- Point the load balancer's health check (or the Kubernetes `readinessProbe`) at
  `/health/ready`, and the `livenessProbe` at `/health/live`.
- Set `AUTOXIDE_HTTP_DRAIN_SECONDS` longer than the load balancer needs to take a server
  out: its check interval times the number of failed checks it waits for. A check every
  5 seconds that gives up after 2 failures needs more than 10, so `15`.
- Give the process time for both phases before it is killed: Docker Compose
  `stop_grace_period`, Kubernetes `terminationGracePeriodSeconds`, systemd
  `TimeoutStopSec` must be at least drain + shutdown (`45s` for `15` + `30`). Docker waits
  only 10 seconds by default; the `compose.yml` in this repository sets `40s`, enough for
  no drain — raise it when you set one.
- Start the new servers and wait until their `/health/ready` answers `200` before stopping
  the old ones.

With a single server and no load balancer, keep the drain at `0`: there is nowhere else to
send requests, and the drain would only delay the stop.

## Keys for encrypted data and the audit log

Two things use keys beyond `AUTOXIDE_SECRET_KEY` (the master key):

- **The audit log is signed.** Each tenant's audit chain is keyed with an HMAC key of its own, kept in the table
  `kernel_data_keys` and wrapped with the installation key (derived from `AUTOXIDE_SECRET_KEY`). Someone who can write to
  the database cannot edit, delete or insert audit entries without
  `autoxide doctor` (check `audit.chain`) reporting it. Nothing to configure. On its own it does **not** catch an
  older signed chain head put back (from a backup) with the entries after it deleted, or the whole database restored
  to an older copy: for that, anchor the chain outside.
- **Checkpoints outside the database.** Set `AUTOXIDE_AUDIT_ANCHOR_DIR` to a directory on storage that whoever can
  write to the database cannot rewrite (another machine, a write-once mount). Every 15 minutes, for each tenant with
  new entries, a checkpoint (sequence number and chain hash, no personal data) signed with the tenant's Ed25519 key is
  written there, one file per checkpoint, never overwritten. `autoxide doctor` compares the chain with the newest
  checkpoint and reports audit entries left without a checkpoint for more than 45 minutes (the job is not running or
  was blocked); `autoxide task audit.verify_anchors` compares it with every checkpoint. A chain cut back or rebuilt
  before a checkpoint is reported. Right after you turn checkpoints on, `doctor` reports older entries until the first
  run of the job (within 15 minutes). A connector module can provide another store instead of the directory.
- **Tenant keys** (for encrypting sensitive personal data field by field, rolled out module by module): one random key
  per tenant, kept in a **key store** — a directory outside the database and outside its backups, set with
  `AUTOXIDE_KEY_STORE` (an absolute path, `0700`, files `0600`). The database only records a check value of each key,
  so a copy of the database alone opens nothing.

**Create the keys.** Set `AUTOXIDE_KEY_STORE` on every server (servers share one key store: a shared volume, or one
copy restored on each), then:

```sh
autoxide keys init     # creates the key of every tenant that has none; never replaces a key
autoxide keys status   # one line per tenant: key ready / missing / destroyed, data keys
```

Run `autoxide keys init` again after creating tenants. A key the database recorded but the key store does not have is
an error (`db.tenant_key_missing`): Autoxide never creates a new key in its place, because data under the old key would
be lost silently.

**Back up the key store** apart from the database: another place, other credentials. Restoring needs a key store
backup **as new as or newer than** the database backup (a tenant created after the key store backup has lost its key)
and the `AUTOXIDE_SECRET_KEY` that wrapped it. Keep key store backups no longer than you must keep deleted tenants'
data: erasing a tenant destroys its key, and the encrypted data in older database backups becomes unreadable only
once every copy of that key is gone.

**Rotate the installation key** (routine, or after a leak): set the new `AUTOXIDE_SECRET_KEY` with the old one in
`AUTOXIDE_SECRET_KEY_PREVIOUS` on every server, restart, run `autoxide secrets reseal` and `autoxide keys rotate-kek`
(wraps every tenant key and every installation-wrapped data key again, without changing any of them), back up the key
store again, then remove the old key. With the master key kept in the database (`AUTOXIDE_SECRET_KEY` unset), a copy of
the database and of the key store together open everything: `autoxide doctor` warns.

**Losing a key.** Losing the key store (or the `AUTOXIDE_SECRET_KEY` that wraps it) loses the data encrypted under
those tenant keys — restore the key store from its backup. Losing the audit chain key (a deleted `kernel_data_keys`
row, or a lost `AUTOXIDE_SECRET_KEY`) loses the ability to **verify** the audit log, not the entries themselves.

## Scheduled backups

Besides `autoxide backup` run by hand, every process that runs background work backs up every
database it handles each `AUTOXIDE_BACKUP_INTERVAL_HOURS` hours (default 24; `0` turns this off),
the same way `autoxide backup` does, into the file storage of the `files` module (the directory or
the S3 bucket) under `kernel/backups/<database>/<id>/`. Only the newest `AUTOXIDE_BACKUP_KEEP` good
backups of each database are kept (default 7). Each backup is a `backup.json`, a `database.sqlite`
and, with `AUTOXIDE_BACKUP_INCLUDE_FILES=true`, the stored files under `files/`.

- The backups sit on the same storage as the uploads, so they protect against lost or broken data,
  not against losing that storage: copy the bucket or directory (backups and uploads) to another
  place, for example with the bucket's replication or a nightly `rclone sync`. That is also why the
  files are not copied into each backup by default.
- To restore one, copy its directory out of the storage (for S3:
  `aws s3 cp --recursive s3://<bucket>/kernel/backups/main/<id>/ ./restore/`; for a directory,
  `cp -r`), then restore that directory as in "Restoring, step by step" below.
- Each run is recorded in the table `kernel_backups` (status, size, error). `autoxide doctor` warns
  when a database has no good backup from the last two intervals, and `/metrics` has
  `backup_last_success_timestamp_seconds`, `backup_runs_total`, `backup_duration_seconds` and
  `backup_size_bytes` (alerts `AutoxideBackupTooOld`, `AutoxideBackupFailed`).
- A backup holds personal data. Data erased on someone's request stays in the backups made before,
  until they are rotated out (`AUTOXIDE_BACKUP_KEEP` × interval): say so in your privacy notice.
  Keep the storage private, in the country where the tenants' data must stay, and keep
  `AUTOXIDE_SECRET_KEY` apart from it. Accounting records that must be kept for 10 years live in the
  `invoices` and `ledger` modules, not in rotated backups. (Legal details: check the original texts
  or someone qualified.)
- While a backup of a SQLite database runs, its `-wal` file grows until the backup ends: plan disk
  space for it.

### Restoring, step by step

Practise this before you need it: the test `dien_tap_backup_restore_roi_khoi_dong` does the same on
every push to `main` and every pull request that touches backup or restore.

1. **Get the backup directory.** From a scheduled backup, copy `kernel/backups/<database>/<id>/` out
   of the file storage (S3: `aws s3 cp --recursive s3://<bucket>/kernel/backups/main/<id>/ ./restore/`;
   a directory: `cp -r`). Take the newest row with status `succeeded` in `kernel_backups`, or the
   newest directory. From `autoxide backup`, use its directory as it is. Only restore backups you
   made yourself.
2. **Prepare an empty target**: a new, empty database (`createdb` on PostgreSQL, or a path to a
   SQLite file that does not exist yet) and an empty file storage. Use the same
   `AUTOXIDE_SECRET_KEY` as when the backup was made, or the encrypted secrets in it cannot be read.
   A backup taken from PostgreSQL can be restored into SQLite and the other way round.
3. **Stop the servers** that point at the target, then run `autoxide restore <directory>` with
   `DATABASE_URL` and the file storage settings of the target. It applies the migrations of this
   version, copies every table and file, and refuses a database that already has Autoxide tables.
4. **Start and check**: `autoxide doctor`, then `autoxide serve`; `/health/ready` must answer `200`
   and an administrator must be able to sign in. Run `autoxide migrate up --all` first in
   multi-tenant mode.
5. **Multi-tenant mode**: `autoxide backup --all` also backs up every placement's database and its
   own file storage into `placements/<name>/`. Restore the main database as above, and a placement
   whose database or storage was lost with `autoxide restore --placement <name> <directory>` (its
   database empty again at the same address); only the tenants on it wait meanwhile. To get back the data of a single tenant, restore the backup into a temporary installation
   and read or export that tenant's data from there; there is no command that restores one tenant
   into a live database.

## Encrypted off-site backups and point-in-time recovery

`autoxide backup` and the scheduled backups are consistent snapshots: restoring one brings the data
back as it was when it was taken, and what happened after is lost. Two additions cover the rest.

### Encrypting a backup before it leaves the machine

A backup holds every module's data, personal data included. Encrypt it before copying it to another
machine or a bucket, for example with [age](https://age-encryption.org) and a key pair whose private
half is kept offline:

```bash
age-keygen -o backup-key.txt            # once; keep backup-key.txt offline, apart from the backups
age-keygen -y backup-key.txt            # prints the public key, age1…, used below

autoxide backup "backups/$(date +%F)"
tar -C backups -c "$(date +%F)" | age -r age1… > "autoxide-$(date +%F).tar.age"
# copy autoxide-<date>.tar.age off-site, then delete the clear directory

# to restore: decrypt, then restore the directory as in "Restoring, step by step"
age -d -i backup-key.txt autoxide-2026-11-21.tar.age | tar -x -C restore/
```

Keep `AUTOXIDE_SECRET_KEY` apart from the backups as well: without it the encrypted secrets inside a
backup cannot be read, which is the point.

### Point-in-time recovery on PostgreSQL

To get the database back as it was at any second — just before a wrong bulk change, for example —
PostgreSQL must keep its write-ahead log (WAL) next to regular base backups. Autoxide needs nothing
special for this: it is the standard PostgreSQL setup.

- **Managed PostgreSQL** (Amazon RDS, Google Cloud SQL, Azure, …): turn on automated backups with
  point-in-time recovery and storage encryption in the provider's console; restoring creates a new
  database at the time you choose. Point `DATABASE_URL` at it.
- **Your own server**: [pgBackRest](https://pgbackrest.org) keeps base backups and WAL in a bucket,
  encrypted on the database server before they are sent. A sketch (check the pgBackRest user guide
  of your version; on Debian or Ubuntu, `apt install pgbackrest`; with the `compose.yml` PostgreSQL
  container, use an image that adds it):

  ```ini
  # /etc/pgbackrest/pgbackrest.conf
  [global]
  repo1-type=s3
  repo1-s3-bucket=<bucket>
  repo1-s3-endpoint=s3.<region>.amazonaws.com
  repo1-s3-region=<region>
  repo1-path=/pgbackrest
  # client-side encryption: a long random value, kept apart from the bucket
  repo1-cipher-type=aes-256-cbc
  repo1-cipher-pass=<openssl rand -base64 48>
  repo1-retention-full=2

  [autoxide]
  pg1-path=/var/lib/postgresql/16/main
  ```

  ```ini
  # postgresql.conf
  wal_level = replica
  archive_mode = on
  archive_command = 'pgbackrest --stanza=autoxide archive-push %p'
  ```

  The S3 keys go in `PGBACKREST_REPO1_S3_KEY` and `PGBACKREST_REPO1_S3_KEY_SECRET` (or
  `repo1-s3-key`, `repo1-s3-key-secret` in a file only `postgres` reads). Then, as the `postgres`
  user:

  ```bash
  pgbackrest --stanza=autoxide stanza-create
  pgbackrest --stanza=autoxide check
  pgbackrest --stanza=autoxide --type=full backup   # weekly, from cron
  pgbackrest --stanza=autoxide --type=diff backup   # daily, from cron
  ```

  To go back to a point in time: stop the Autoxide servers and PostgreSQL, then

  ```bash
  pgbackrest --stanza=autoxide --delta --type=time --target-action=promote \
    "--target=2026-11-21 09:59:00+00" restore
  ```

  start PostgreSQL, run `autoxide doctor`, then start the servers.

Point-in-time recovery covers the database only. Files in S3 are not rolled back with it: turn on
versioning of the bucket to get deleted or overwritten files back. In multi-tenant mode each
placement is its own database and needs its own setup. Practise a restore before you need one, as
for snapshots.

## Recovery objectives (RPO and RTO)

Two numbers describe what a disaster costs. **RPO** (recovery point objective): how much recent data you can lose —
the time between the last copy and the failure. **RTO** (recovery time objective): how long the service is down
until it answers again. They depend on how you deploy, not on Autoxide alone. The table gives what each setup in this
guide reaches with its defaults and what to change for better; measure your own RTO by practising a restore.

| Setup | What fails | RPO | RTO | Better with |
| ----- | ---------- | --- | --- | ----------- |
| B / C: one server, SQLite, scheduled backups | the disk or the machine | up to `AUTOXIDE_BACKUP_INTERVAL_HOURS` (default 24 h), plus files since the last copy | new machine + copy the backup + `autoxide restore` + start: minutes for a database of a few GB | a shorter interval (`1`), backups copied off the machine (encrypted) |
| A: Docker Compose, PostgreSQL, scheduled backups only | the database volume | up to the backup interval | as above, restore into a new PostgreSQL | point-in-time recovery |
| PostgreSQL with point-in-time recovery (managed, or pgBackRest) | a wrong bulk change, the database server | seconds to minutes (the WAL not yet archived; `archive_timeout`) | restore the base backup + replay WAL: from minutes to an hour, by size | a standby replica |
| Several servers behind a load balancer, PostgreSQL with a standby | one app server | none (servers keep no state) | the load balancer's health check: seconds | — |
| | the primary database | none with synchronous replication; else seconds | the failover of your PostgreSQL service (often 1–2 minutes); servers reconnect by themselves | — |
| Multi-tenant, tenants on their own database (placement) | one placement's database or file storage | that placement's backups or point-in-time recovery | `autoxide restore --placement <name>`; only the tenants on it wait (`503 tenant_maintenance`), the others keep working | per-placement point-in-time recovery |
| Files on S3 | deleted or overwritten files | none with bucket versioning; else the last copy of the bucket | restore the versions you need | versioning + replication to another region |

Notes:

- A scheduled backup lives on the same storage as the uploads: until it is copied elsewhere, losing that storage
  loses both. The RPO above assumes the copy exists.
- Restoring needs the same `AUTOXIDE_SECRET_KEY` as when the backup was taken; keep it apart from the backups, and
  count the time to get it in your RTO.
- Jobs and events that were waiting when the backup was taken are in it and run after the restore; work done after
  the backup (mail sent, payments taken by a partner) happened outside and is not undone: check provider dashboards
  after a restore that loses data.
- **What the CI practises** on every push to `main`, before every release and on every pull request that touches
  backup, restore, file storage, migrations or the dependencies, on SQLite and PostgreSQL: a restore of the main database with its
  files into an empty database, then sign-in and data checked through the API (`dien_tap_backup_restore_roi_khoi_dong`);
  `backup --all` and `restore --placement` when a placement's database comes back empty
  (`multi_backup_all_roi_restore_placement`); and a tenant on its own database **and** its own file storage, both lost,
  brought back with `restore --placement`, its files byte for byte, while a tenant on the shared database keeps
  working (`dien_tap_khoi_phuc_khach_co_database_va_kho_file_rieng`).

## Monitoring

Turn on `AUTOXIDE_HTTP_METRICS=true`. `/metrics` has no authentication, so give it its own port with
`AUTOXIDE_HTTP_METRICS_ADDRESS` — `127.0.0.1:9090` on a machine, `0.0.0.0:9090` in a container or a
Kubernetes pod (publish that port to Prometheus only, never to the internet) — and point Prometheus
at it; `/metrics` then leaves the API port. Without it, `/metrics` is served on the API port: block
it in the reverse proxy and scrape it from the machine itself. Besides the request figures (`http_requests_total`,
`http_request_duration_seconds`), every process that runs background work (`AUTOXIDE_PROCESS_ROLE`
`all` or `worker`) updates the backlog gauges every `AUTOXIDE_METRICS_BACKLOG_SECONDS` (default 30),
labelled by `database` and `module`:

| Gauge | Meaning |
|---|---|
| `jobs_pending` | Jobs not done yet, scheduled ones included |
| `jobs_oldest_pending_seconds` | How long the oldest job that is due has waited (0 when none) |
| `jobs_dead` | Jobs in the dead-letter queue (`autoxide jobs failed`) |
| `events_pending`, `events_oldest_pending_seconds`, `events_dead` | The same for events waiting to be delivered to subscribers, counting each subscribing module still to be retried |
| `database_connections{pool,state}`, `database_connections_max{pool}` | Connections of the `read` and `write` pools, `in_use` or `idle`, and their maximum |

The `database` label names the database (`main`, or the placement of a tenant with its own database);
past `AUTOXIDE_METRICS_MAX_DATABASE_LABELS` (default 50) databases, the others are added up under
`database="other"`. There is no label per tenant: look a tenant up in the logs and traces.

**One tenant.** Metrics have no tenant label (a label per tenant would make Prometheus series grow
without bound). To look into one tenant:

- **Logs and traces.** Every request line carries `tenant_id` once the tenant is known (in JSON logs
  under `span.tenant_id`), and so do the spans of background jobs (`job`), event deliveries
  (`event_delivery`) and MCP tools (`mcp_tool`); with `OTEL_EXPORTER_OTLP_ENDPOINT` the traces carry the
  same `tenant_id` attribute. Filter by it: `jq 'select(.span.tenant_id == "<id>")'`, or
  `tenant_id="<id>"` in your log or trace search.
- **Trace names and links.** Spans follow the OpenTelemetry semantic conventions: requests are
  `<METHOD> <route>` (`http.request.method`, `http.route`, `http.response.status_code`, `error.type` on 5xx),
  jobs and event deliveries are `process <kind or event>` (`messaging.*`), calls to providers are client
  spans (`server.address`, never the URL). Every outgoing call (providers, AI, object storage, identity
  providers, webhooks) carries `traceparent`, so a service that traces joins the same trace. A job queued or
  an event recorded during a request keeps that request's `traceparent` in its row: the job run and the event
  delivery are child spans of the request, in the same trace, even when they run later or in a worker process.
  The resource carries `service.name` and `service.version`.
  `traceparent` holds only random trace and span ids, never data; it also reaches addresses tenants choose
  (webhook targets, OAuth client metadata), as W3C Trace Context intends.
- **Usage.** `GET /api/v1/plans/tenants/{tenant_id}/usage` (module `plans`) gives the tenant's use of
  each limit.
- **Backlog.** `GET /api/v1/kernel/ops/backlog` (platform staff, `kernel.ops.read`) counts the waiting
  jobs and events of each database and module; a tenant with its own database is its own line.

The repository ships ready-made files:

- [`deploy/prometheus/autoxide-alerts.yml`](../deploy/prometheus/autoxide-alerts.yml): alerting
  rules — server errors above 2%, slow p95, a job waiting more than 10 minutes, jobs going to the
  dead-letter queue, events not delivered for 5 minutes, a connection pool 90% used. Each rule has an
  `action` annotation saying what to do; the steps are in the runbook below. Add it to `rule_files`
  in `prometheus.yml` and route the alerts with Alertmanager.
- [`deploy/grafana/autoxide-dashboard.json`](../deploy/grafana/autoxide-dashboard.json): a Grafana
  dashboard (Dashboards › New › Import) with requests, errors, p95 by route, backlogs, the dead-letter
  queue and connections, filtered by database.

With several worker processes each one publishes the same gauges (one series per `instance`); the
rules and the dashboard take the largest value, not the sum.

## Runbook

Each case: what you see, how to check, how to fix it. Incidents that need decisions and several steps (a leaked key,
mass revocation, restoring one tenant, lost data) are in [`RUNBOOK.md`](RUNBOOK.md).

### Server errors

- **Sign:** alert `AutoxideHigh5xxRate`; clients get `500` problems.
- **Check:** every error response carries a `request_id`; search the logs for it. `autoxide doctor`
  checks the configuration, the database, migrations, file storage and mail in one go.
- **Fix:** what the log says (a database that went away, a full disk, an outside service down). An
  error inside the code is a bug: report it with the log lines, without secrets or personal data.

### Slow requests

- **Sign:** alert `AutoxideSlowP95` names the route.
- **Check:** whether `database_connections` is near its maximum (requests wait for a connection), and
  the query plan of that route's queries (`EXPLAIN ANALYZE` on PostgreSQL, `EXPLAIN QUERY PLAN` on
  SQLite).
- **Fix:** a missing index belongs in a new migration of the module that owns the table; a pool too
  small, see "Database connections".

### Stuck queue

- **Sign:** alert `AutoxideJobsStuck` or `AutoxideEventsBacklog`; mail, webhooks or reports arrive late.
- **Check:** that at least one process runs with `AUTOXIDE_PROCESS_ROLE` `all` or `worker`
  (`/health/ready` of that process, its logs); `jobs_pending` by module shows which module is behind;
  in multi-tenant mode a database still being migrated (`503 tenant_maintenance`) waits until
  `autoxide migrate up --all` finishes.
- **Fix:** start (or restart) the worker; raise `AUTOXIDE_JOBS_CONCURRENCY` or add worker processes
  when one module always has a long queue. Events wait for a subscriber that keeps failing: its error
  is in the logs (`event delivery failed`).

### Dead-letter queue

- **Sign:** alert `AutoxideDeadLetterGrowing`; `jobs_dead` goes up.
- **Check:** `autoxide jobs failed` lists the jobs that gave up, newest first, with their last error
  (`--module` to narrow).
- **Fix:** fix the cause first (a wrong SMTP password, an outside service down), then
  `autoxide jobs retry <module> <id>` for each job. A job retried before the fix goes back to the
  queue only to fail again.

### Too many connections

- **Sign:** requests wait before any byte is answered; `/health/ready` is slow or times out, while the
  process is otherwise healthy.
- **Check:** open connections (`ss -tn state established '( sport = :8080 )' | wc -l`) against
  `AUTOXIDE_HTTP_MAX_CONNECTIONS`; at the limit, new connections — health checks on the same port
  included — wait until one closes.
- **Fix:** limit connections per client in the reverse proxy (most of a flood comes from few clients),
  then raise the setting together with the open file limit. Give the liveness probe a timeout and a
  failure threshold that ride out a short saturation (`/health/live`, for example 5 seconds × 3): a
  restart drops every connection; a slow readiness probe only takes the instance out of rotation, which
  is what you want while it is full.

### Database connections

- **Sign:** alert `AutoxideDbPoolExhausted`; slow requests that wait for a connection.
- **Check:** `database_connections{state="in_use"}` by pool; on PostgreSQL, long queries in
  `pg_stat_activity`.
- **Fix:** end what holds connections (a slow query, a stuck job), then raise
  `AUTOXIDE_DATABASE_READ_CONNECTIONS` / `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` — every process opens
  that many, so keep the total under the server's `max_connections`. SQLite has one write connection
  by design. Public text search (content posts with `q`, `/public/search`, suggestions) never takes
  more than the read pool minus 2 per database (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY`, lowered
  automatically and logged once; a read pool of 2 or 3 allows a single search, a pool of 1 keeps nothing free, so give
  the read pool at least 4 connections when public search matters), and gives up after 2 seconds, waiting for a connection included.

### Database full

- **Sign:** writes fail with "disk full" or "no space left on device" in the logs.
- **Check:** SQLite: the size of the database file and of its `-wal` file (a long-running read, a
  backup for example, keeps the `-wal` file growing until it ends). PostgreSQL: the largest tables,
  `SELECT relname, pg_size_pretty(pg_total_relation_size(relid)) FROM pg_statio_user_tables ORDER BY
  pg_total_relation_size(relid) DESC LIMIT 10;`.
- **Fix:** free or add disk space first. Finished jobs and delivered events are removed after 7 days
  on their own; on PostgreSQL run `VACUUM` on a large table after deleting much from it.

### Backups

- **Sign:** alert `AutoxideBackupTooOld` or `AutoxideBackupFailed`; `autoxide doctor` warns about
  `kernel.backup_age`.
- **Check:** the newest rows of `kernel_backups` for that database (`status`, `error`), the log line
  `backup failed`, free space on the server (a backup is first built in the temporary directory, as
  large as the database) and on the file storage.
- **Fix:** what the error says (no `files` module, a full disk, storage credentials). A row stuck
  in `running` whose process died is marked `failed` by the next run after 15 minutes. Take a backup
  by hand with `autoxide backup <directory>` until the scheduled ones work again.

### A key leaked

- `AUTOXIDE_AUTH_TOKEN_SECRET`: set a new value on every server and restart, WITHOUT putting the leaked
  one in `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`. Every access token stops working; clients get a new
  one with their refresh token, which stays valid. (Routine changes keep the old key there for a
  while so nobody notices — see "Get the code and set the secrets".)
- `AUTOXIDE_SECRET_KEY`: rotate it as described in "Get the code and set the secrets" (new value,
  old one in `AUTOXIDE_SECRET_KEY_PREVIOUS`, `autoxide secrets reseal`). Backups taken before still open
  with the old key: delete them or keep them as safe as the key. Counters by visitor address start
  again under the new key.
- An API key or a webhook secret: revoke the key, rotate the webhook secret from the API.

### The last administrator is gone

- **Sign:** nobody can sign in with the `admin` role (the account was removed, locked out, or the
  person left). `autoxide doctor` warns when no active administrator exists.
- **Fix:** on the server, `autoxide user create --email … --name … --admin` makes a new administrator
  and prints its password. For an administrator who only lost their second factor or passkeys:
  `autoxide user reset-mfa` / `autoxide user remove-passkeys`.

### Migration locks

Only one process migrates at a time. There are two locks: one for the main database (`migrate up`, a
server starting with `AUTOXIDE_MIGRATE_ON_START`) and one for the tenant databases (`migrate up --all`
takes it after the first, the background migration runs and tenant moves take only it), so a long run
over the tenant databases never holds up a server that starts. On PostgreSQL each lock is an advisory
lock on its own connection; if a proxy or a failover cuts that connection the lock is gone, and the
run stops before the next tenant database (run it again). Keep PgBouncer in session mode for the
command, or point it straight at the database. On SQLite the locks are files next to the database
(`.migrate-lock`, `.placements-lock`); an in-memory SQLite database has no lock (one process only).
`migrate up --all` keeps the main lock while it waits (up to 15 minutes) for the tenant-database lock,
so during that wait a server that starts with work to do on start (`AUTOXIDE_MIGRATE_ON_START`, the
first administrator, start-up tasks) waits too.
During a rolling update from a release older than this lock, servers of the old version may still run
a migration run without it: let the update finish before starting runs from the API.

### Updating while two versions run

During a rolling update, old and new servers run side by side on the same database, so a release
changes the database in two steps ("expand, then contract"):

1. **Expand:** the new version adds what it needs (a new column, nullable or with a default; a new
   table) and writes both the old and the new shape. The old version keeps working: it does not know
   the new column.
2. **Contract:** a later release, once no server of the old version runs, stops writing the old shape
   and drops it.

`autoxide serve` refuses to start while migrations are missing, so run `autoxide migrate up --all`
(the main database, then every tenant database; the same as `migrate up` in single-tenant mode)
before starting the new servers, then replace the old ones as in
"Updating without dropping requests".

Exception: the release that adds the yearly withholding totals of `ledger` (the 30% PIT reduction, see
[`TAX.md`](TAX.md)). Old servers book `TaxWithheld` entries without adding them to the seller's yearly
revenue, so a rolling update can under-count it and reduce a payment that should be withheld in full.
Stop every server of the old version before starting the new one for this release.

### Upgrading with one command

`autoxide upgrade`, run with the binary of the new release once its servers are about to start,
does the whole upgrade:

1. Checks the database can be upgraded: it works out the installed release from the migrations
   already applied, refuses a release older than the oldest one it upgrades from (0.14.0; upgrade to
   that one first), and lists the manual steps of the releases in between. Do each one, then run
   again with `--confirm <id>` for each. It also refuses a database migrated by a newer release
   (error `kernel.database_newer`).
2. Backs up the main database, every tenant database that has pending migrations and their files,
   the way `autoxide backup --all` does, before the first migration, into `--backup-dir` (default:
   `backups/upgrade-<from>-to-<to>-<time>` in the current directory; inside a container, mount it on
   a volume). If the backup fails, nothing is migrated. `--no-backup` skips it: use it only when you
   have another way back (point-in-time recovery, a snapshot of the volume). A new install has
   nothing to back up. A tenant database that cannot be read, or that is empty (a wrong address or a
   volume not mounted: a tenant database added earlier was migrated when it was added), cannot be
   backed up, so the command refuses and names it. A module turned off that still holds data makes
   the backup refuse too (see `autoxide doctor`); then upgrade with `--no-backup` after a backup of
   your own. `--backup recent` takes no backup and relies on the scheduled backups instead
   (`AUTOXIDE_BACKUP_INTERVAL_HOURS`): it refuses unless each of those databases has a good scheduled
   backup newer than `--backup-max-age-hours` (default 24) whose files are still in the file
   storage. The report lists them under `recent_backups` (with their folder in the storage), and they
   are kept for 30 days whatever `AUTOXIDE_BACKUP_KEEP` says, then rotate as usual. Unlike
   `--backup now`, a scheduled backup holds no uploaded files unless `AUTOXIDE_BACKUP_INCLUDE_FILES=true`:
   keep a copy of the file storage (bucket or directory) of your own.
3. Applies the migrations of the main database, then of every tenant database, `--parallel` of them at
   the same time (1 to 16, default 2; always 1 when the main database is SQLite; tenant databases that
   point to the same database one after the other). A tenant database
   that fails does not stop the others. Each tenant database is checked against the release table
   too (too old, or a manual step not confirmed), like the main database. The tenant part is recorded
   as a migration run of kind `upgrade` with both releases (`GET /api/v1/kernel/placements/migrations`);
   a run of the tenant databases queued from the API meanwhile becomes part of it.
4. Runs the checks of `autoxide doctor` and prints a report with the way back: `rollback --to` the
   release you came from, or restore the backup.

`--dry-run` only prints what it would do, and only reads: the servers of the current release keep
serving every tenant meanwhile. `--json` prints the report as JSON for scripts:
`outcome` is one of `up_to_date`, `planned`, `done`, `partial`, `failed` or `refused`. The
other fields are `from`, `to`, `backup`, `recent_backups` (with `--backup recent` only),
`parallel`, `databases` (each with `pending`, `applied` and `error`), `doctor_failed` and
`rollback`. The exit code is:

- 0: done, or nothing to do;
- 1: refused before changing anything, or the main database could not be upgraded;
- 2: invalid configuration;
- 3: the main database is upgraded but some tenant databases failed.

Running it again continues where it stopped: what is applied is skipped. A rerun takes a new backup
of the main database and of the tenant databases still behind, not of those already upgraded; its
report keeps the release you came from and names the backup of the first run (`earlier_backup`).

### Knowing a new release is out

`autoxide doctor` adds a line `update` that says whether a newer release than the binary exists (a
warning, never a failure). To find out it makes one HTTPS request to the project's GitHub page
(`/releases/latest`), at most 3 seconds, at the same time as its other checks; it reads only the
name of the release GitHub points to, follows no redirect and sends nothing about your installation
(no version, host name or identifier; the `User-Agent` is just `autoxide`). Without Internet access
the line only says the check could not be made. `autoxide serve` never makes this request. Set
`AUTOXIDE_UPDATE_CHECK=false` to turn the check off.

### Rolling back to an earlier release

`autoxide rollback --to X.Y.Z` brings the main database and every tenant database back to the
migrations of release `X.Y.Z` (0.14.0 or later), so the servers of that release start again. Run it
with the binary of the release you are leaving: only it knows how to revert its own migrations.

1. `autoxide rollback --to X.Y.Z --dry-run` lists, per database, the migrations it would revert, the
   tables and columns it would drop with how many rows or values they hold (a column that only holds
   its default value loses nothing), and the rows a revert deletes. It changes nothing. On SQLite it
   works on a copy of the database, in a private directory (`.autoxide-rollback-…`, readable by the
   server's user only) next to the database file, deleted when it is done: keep free space the size
   of the database there. The real run, once the servers are stopped, measures without a copy. On
   PostgreSQL it runs the reverts inside a transaction that is
   rolled back, so for that time it holds locks on the tables it changes: it waits at most
   `--lock-timeout-seconds` (default 2) for a busy table, then stops and says so — run it when the
   load is low, or once the servers are stopped.
2. Stop every server and worker of the current release. If the dry run shows data that would be
   dropped, take a backup first (`autoxide backup`).
3. `autoxide rollback --to X.Y.Z --yes`, adding `--accept-data-loss` when data is dropped. Tenant
   databases go first, the main database last; if a tenant database fails, the main database is
   left as it is: fix the cause and run the same command again.
4. Start the servers of `X.Y.Z`.

Modules your own binary adds (`.module(…)`) are not in the release table: the rollback leaves their
migrations as they are and says so; `--revert-untracked` reverts them too. The rollback is recorded as
a migration run of kind `rollback`; when the target release predates that record (0.19.0 and
earlier), the run is closed before the main database is rolled back, and an error there is only
printed.

A migration that cannot give an earlier release its data back (the contract step of an expand–contract
change) refuses the rollback; the changelog lists such migrations under the upgrade notes, and the way
back across them is the backup taken before the upgrade.

## Checklist before going live

- [ ] `AUTOXIDE_AUTH_TOKEN_SECRET` and `AUTOXIDE_SECRET_KEY` set to long random values, kept
      secret (`autoxide doctor` warns when one is missing)
- [ ] TLS in front (reverse proxy), port 8080 not reachable from the internet
- [ ] `AUTOXIDE_HTTP_CLIENT_IP_HEADER` set to your proxy's header
- [ ] SMTP configured, so password reset and email verification work
- [ ] Backups taken on a schedule and copied to another machine; a restore tried once
- [ ] `/health/ready` watched by your monitoring
- [ ] Placement countries recorded (`autoxide placement country`) when tenants must keep data in Vietnam,
      and `incident.alert_emails` set for the 72-hour breach reminders
