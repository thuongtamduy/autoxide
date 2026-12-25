# Installing Autoxide

A release is a git tag `vX.Y.Z` ([list and notes](https://github.com/thuongtamduy/autoxide/releases)); there is no image
or binary to download: every way below builds one from the tag. Pick one way to install. Running it afterwards
(settings, upgrades, backups, tenants, monitoring): [`OPERATIONS.md`](OPERATIONS.md). Incidents: [`RUNBOOK.md`](RUNBOOK.md). What you, not the server, must secure:
[Operator responsibilities](THREAT_MODEL.md#operator-responsibilities).

| Way | Good for | You need | Database |
| --- | --- | --- | --- |
| [A. Docker Compose](#a-docker-compose-with-postgresql) | Production, several writers, several servers | Docker with Compose | PostgreSQL 19, in a container |
| [B. One binary](#b-one-binary-with-sqlite) | Small install on one machine, trying it | Rust to build | SQLite file `data/autoxide.sqlite` |
| [B+. One binary, PostgreSQL](#b-one-binary-with-postgresql-from-scratch) | As B, with a PostgreSQL you run | As B | Your PostgreSQL |
| [C. One container](#c-one-container-with-sqlite) | Trying it | Docker | SQLite in a volume |

SQLite can move to PostgreSQL later without losing data ([below](#moving-from-sqlite-to-postgresql)).

## Secrets

| Secret | Purpose |
| --- | --- |
| `AUTOXIDE_AUTH_TOKEN_SECRET` | Optional. Signs access tokens; same on every server. Unset: the key is derived from `AUTOXIDE_SECRET_KEY` (or the key kept in the database), so it is stable across restarts and servers. Moving from a set value to the derived key makes access tokens already issued fail once (clients refresh) |
| `AUTOXIDE_SECRET_KEY` | Signs short-lived tokens, keys hashes of visitors' IP addresses, encrypts stored secrets. **Required** when `AUTOXIDE_HTTP_PUBLIC_URL` is `https://…` or `AUTOXIDE_TENANCY_MODE=multi` (the server refuses to start). Keep a copy apart from the database and its backups |
| `POSTGRES_PASSWORD` | Database password (A only) |

Make each with `openssl rand -base64 48`. Keep `.env` out of git, mode `600`. Rotation:
[OPERATIONS.md](OPERATIONS.md#secrets-and-key-rotation).

**From a file** (Docker or Kubernetes secrets, systemd credentials): every secret setting also reads `<NAME>_FILE`, the
path of a file holding the value (surrounding whitespace is removed): `DATABASE_URL_FILE`, `DATABASE_READ_URL_FILE`,
`AUTOXIDE_SECRET_KEY_FILE`, `AUTOXIDE_AUTH_TOKEN_SECRET_FILE`, `AUTOXIDE_MAIL_SMTP_URL_FILE`,
`AWS_SECRET_ACCESS_KEY_FILE`, and so on (a setting marked secret in [`.env.example`](../.env.example)). Set the name or
its `_FILE`, not both: the server refuses to start. `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_FILE` reads the first line.

## A. Docker Compose with PostgreSQL

### 1. Get the code and set the secrets

```bash
git clone --branch vX.Y.Z https://github.com/thuongtamduy/autoxide.git autoxide   # the release you install
cd autoxide
printf 'POSTGRES_PASSWORD=%s\nAUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -hex 24)" "$(openssl rand -base64 48 | tr -d '\n')" \
  "$(openssl rand -base64 48 | tr -d '\n')" > .env
chmod 600 .env
```

### 2. Start

The first start builds the image ([time, memory, company proxy](#building-from-source)):

```bash
docker compose up -d --build
```

Several servers: build once, `docker push` to your own registry, set `AUTOXIDE_IMAGE=<registry>/autoxide:<version>` in
`.env` on each and start with `docker compose up -d --no-build`.

Compose starts PostgreSQL, runs `autoxide upgrade` once (service `upgrade`), then the server on `127.0.0.1:8080`.
`curl http://127.0.0.1:8080/health/ready` answers `{"data":{"status":"ok"}}` when ready.

The image is distroless (no shell, no `curl`) and runs as user `10001`. `autoxide healthcheck` (`--live` for
`/health/live`) is its health check, so `docker compose ps` shows `healthy`. To look inside, use `docker debug` or
`kubectl debug`, not `docker exec … sh`.

### 3. Create the first administrator

```bash
docker compose run --rm app user create --email you@example.com --name "Your Name" --admin
```

The password is printed once. Sign in with `POST /api/v1/auth/login`, then turn on two-step sign-in: the built-in
`admin` role gives no permission until the account has an authenticator app or a passkey (403
`mfa_enrollment_required`). Steps: [GETTING-STARTED.md](GETTING-STARTED.md#your-first-requests). The API is described
at `/api/v1/openapi.json`.

The reference data (administrative units of Vietnam) is imported by the worker shortly after start (job
`address.import_bundled`, also after an update that ships a newer list); `compose.yml` also runs
`AUTOXIDE_STARTUP_TASKS=address.import` so it is there before the first request. To load it at once by hand:
`docker compose run --rm app task address.import`.

### 4. Put it on the internet

The server speaks plain HTTP on `127.0.0.1:8080`. Terminate TLS in a reverse proxy, e.g. Caddy
(`/etc/caddy/Caddyfile`):

```text
api.example.com {
    reverse_proxy 127.0.0.1:8080 {
        # Below Autoxide's 30 s idle close (Caddy's default is 2 minutes).
        transport http {
            keepalive 20s
        }
    }
}
```

Tell Autoxide which header carries the client address (rate limits count clients, not the proxy), then restart:

```bash
echo 'AUTOXIDE_HTTP_CLIENT_IP_HEADER=X-Forwarded-For' >> .env
docker compose up -d
```

With only the header set (no `AUTOXIDE_HTTP_TRUSTED_PROXIES`), the address is taken from the header by counting
proxies, so a client that reaches port 8080 directly writes its own address and dodges per-address limits; the server
logs a warning at startup. Either keep port 8080 reachable only from the proxy, or list the proxy addresses in
`AUTOXIDE_HTTP_TRUSTED_PROXIES` ([OPERATIONS.md](OPERATIONS.md#reverse-proxy-and-client-addresses)).

The server speaks HTTP/1.1 and HTTP/2 (`h2c`, without TLS, on by default) to the proxy. When the proxy talks
HTTP/1.1 to Autoxide or does not understand `h2c` (nginx, most load balancers), set `AUTOXIDE_HTTP_HTTP2=false` so
the port serves HTTP/1.1 only and refuses HTTP/2 connections. A connection where no request is running
and no response is sending data (HTTP/1 between requests, HTTP/2 with no open stream, a client that stopped reading)
is asked to close after 30 seconds and dropped after 30 more. Request headers must fit in 32 KiB, over HTTP/1 (`431`
otherwise) and HTTP/2. Keep the proxy's idle timeout towards Autoxide below 30 seconds so it does not reuse a closed
connection: `keepalive 20s` in Caddy's `transport http` block as above; with nginx, `keepalive_timeout 20s;` in the
`upstream` block (its default is 60 seconds). `AUTOXIDE_HTTP_MAX_CONNECTIONS` caps open connections, and
`AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (default `256`) those from one address, counted by the connection itself, not the
header. Behind the proxy every connection comes from the proxy: list its address in `AUTOXIDE_HTTP_TRUSTED_PROXIES`
(not counted then), or set the per-address limit above the connections the proxy opens, or `0`.

Several proxies, a CDN, forged forwarding headers: [OPERATIONS.md](OPERATIONS.md#reverse-proxy-and-client-addresses).
Other settings: [`.env.example`](../.env.example); settings `compose.yml` does not pass on go under `environment:`
of its `x-autoxide` block.

### 5. Update

```bash
docker tag autoxide:local autoxide:<old version>   # keeps the way back without a rebuild
git fetch --tags && git checkout v<new version>
docker compose up -d --build
```

The `upgrade` service backs up the databases with pending migrations into the `backups` volume, migrates and checks
([Upgrading with one command](OPERATIONS.md#upgrading-with-one-command)). If it fails or refuses
(`docker compose logs upgrade`), the server does not start. To go back, with the **new** image:

```bash
docker compose stop app
docker compose run --rm upgrade rollback --to <old version> --dry-run
docker compose run --rm upgrade rollback --to <old version> --yes
git checkout v<old version>
docker tag autoxide:<old version> autoxide:local   # or, without the kept image: docker compose build
docker compose up -d --no-build
```

If the rollback refuses, restore the backup the upgrade took (`/var/lib/autoxide/backups/upgrade-<from>-to-<to>-<time>/`
in the `backups` volume). `compose.yml` runs `upgrade --keep 3`: after a successful upgrade only the newest 3
`upgrade-…` folders stay (only folders of that name holding a `backup.json` are ever removed); change the number, or
drop `--keep` to delete none.

**Before you update PostgreSQL to a new major version** (for example 18 to 19, step 7): the new server starts with an
**empty** database, and `upgrade` then installs a brand-new, empty Autoxide there. It does not fail: it prints a
warning when the `backups` volume already holds earlier `upgrade-…` backups, but that is all it can tell. Move the data
first, as in step 7.

### 6. Back up and restore

```bash
mkdir -p backups && sudo chown 10001 backups
docker compose run --rm -v "$PWD/backups:/backups" app backup "/backups/$(date +%F)"
```

Runs while the server runs; copy the directory off the machine. Restore into a fresh installation (`--no-deps`:
restore needs an empty database, so Compose must not migrate first):

```bash
docker compose up -d --wait postgres
docker compose run --rm --no-deps -v "$PWD/backups:/backups" app restore /backups/2026-11-11
docker compose up -d
```

Restore only backups you made. Details: [Backups](OPERATIONS.md#backups-and-recovery).

### 7. Move from an older PostgreSQL to 19

Autoxide supports PostgreSQL 19 only. It does not read the data of an older major (for 18, `/var/lib/postgresql/18/` in
the `postgres` volume) and starts empty beside it. To move with Compose:

1. With the old version still running (before checking out the new tag), back up as in step 6.
2. Check out the new tag, then:

   ```bash
   docker compose stop app
   docker compose up -d --wait postgres
   docker compose run --rm --no-deps -v "$PWD/backups:/backups" app restore /backups/<date>
   docker compose up -d
   ```

3. Check the data, then `docker compose exec postgres rm -rf /var/lib/postgresql/18`.

A PostgreSQL you run yourself: [`pg_upgrade`](https://www.postgresql.org/docs/19/pgupgrade.html), or dump and restore.

## B. One binary with SQLite

### 1. Build the binary

[Requirements](#building-from-source). Build on the machine that runs it, or on one whose glibc is not newer
(`GLIBC_2.… not found` otherwise):

```bash
git clone --branch vX.Y.Z https://github.com/thuongtamduy/autoxide.git autoxide && cd autoxide
cargo build --release --locked -p autoxide
sudo install -m 755 target/release/autoxide /usr/local/bin/autoxide
autoxide --version
```

Build inside this repository: its `.cargo/config.toml` sets `LIBSQLITE3_FLAGS="-DSQLITE_ENABLE_QPSG"` (SQLite reuses
compiled statements: about half the CPU per request) and `AWS_LC_SYS_USE_SYSTEM=0` (the TLS crypto library is built from
the bundled source, never linked from a copy installed on the machine). A binary built elsewhere (your own workspace,
`cargo install`) should use the same: copy that file or set the variables. `autoxide doctor` warns when the SQLite flag is
missing.

### 2. Prepare a directory

```bash
sudo useradd --system --home-dir /var/lib/autoxide --create-home autoxide
sudo -u autoxide sh -c 'cd /var/lib/autoxide && printf "AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n" "$(openssl rand -base64 48 | tr -d "\n")" "$(openssl rand -base64 48 | tr -d "\n")" > .env && chmod 600 .env'
```

Autoxide reads `.env` from its working directory and writes to `data/` there (`autoxide.sqlite`, `files/`, and
`mail/` until SMTP is set). Values with spaces go in double quotes.

### 3. Migrate and create the first administrator

```bash
cd /var/lib/autoxide
sudo -u autoxide autoxide migrate up
sudo -u autoxide autoxide user create --email you@example.com --name "Your Name" --admin
```

Then sign in and turn on two-step sign-in, as in [GETTING-STARTED.md](GETTING-STARTED.md#your-first-requests): the
`admin` role needs it. With `AUTOXIDE_TENANCY_MODE=multi`, `--tenant <slug>` acts on another tenant. Locked out:
[RUNBOOK.md](RUNBOOK.md#the-last-administrator-is-gone).

### 3b. Try it by hand

`serve` refuses to start while migrations are pending.

```bash
sudo -u autoxide autoxide task address.import        # reference data: administrative units of Vietnam
sudo -u autoxide autoxide serve                      # 127.0.0.1:8080
curl http://127.0.0.1:8080/health/ready              # in another terminal
curl "http://127.0.0.1:8080/api/v1/address/provinces?limit=2"
```

- `/api/docs` (interactive reference) is off: `AUTOXIDE_HTTP_API_DOCS=true`. `/api/v1/openapi.json` is always on.
- Other address: `AUTOXIDE_HTTP_ADDRESS=0.0.0.0:9000` (there is no `AUTOXIDE_PORT`). `autoxide config` names
  misspelled `AUTOXIDE_…` variables.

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
# Files the service creates (SQLite database, uploads, backups) are readable only by the `autoxide` user.
UMask=0077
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
```

On an older install, also make existing data private once: `sudo chmod -R go-rwx /var/lib/autoxide`.

Then a reverse proxy and `AUTOXIDE_HTTP_CLIENT_IP_HEADER`, as in [A.4](#4-put-it-on-the-internet).

### 5. Update

```bash
# In the checkout from step 1
git fetch --tags && git checkout v<new version>
cargo build --release --locked -p autoxide
sudo cp /usr/local/bin/autoxide /usr/local/bin/autoxide-<old version>   # the way back without a rebuild
sudo systemctl stop autoxide
sudo install -m 755 target/release/autoxide /usr/local/bin/autoxide
(cd /var/lib/autoxide && sudo -u autoxide autoxide upgrade)
sudo systemctl start autoxide
```

`upgrade` backs up, migrates and checks: [Upgrading with one command](OPERATIONS.md#upgrading-with-one-command).

### 6. Back up and restore

```bash
cd /var/lib/autoxide
sudo -u autoxide autoxide backup "backups/$(date +%F)"
```

On a new machine: steps 1–2, then `autoxide restore <backup directory>` before starting the service. Several
tenants, refused restores, tables left out: [Backups](OPERATIONS.md#backups-and-recovery).

## B+. One binary with PostgreSQL, from scratch

As B, with your own PostgreSQL (a package or a managed database):

```bash
sudo -u postgres psql -c "CREATE USER autoxide WITH PASSWORD 'choose-a-long-password'" \
  -c "CREATE DATABASE autoxide OWNER autoxide"
printf 'DATABASE_URL=postgres://autoxide:choose-a-long-password@127.0.0.1:5432/autoxide\n' \
  | sudo -u autoxide tee -a /var/lib/autoxide/.env > /dev/null
```

Then B steps 3, 3b and 4. Connection problems: `autoxide doctor` says what to fix.

## C. One container with SQLite

First run: README, [Try it with plain Docker](../README.md#try-it-with-plain-docker) (defines `IMAGE` and `RUN`). Then:

- `serve` does not migrate by itself (error `kernel.migrations_pending`): run `$RUN $IMAGE migrate up` first. On a
  single server, `AUTOXIDE_MIGRATE_ON_START=true` migrates on start instead (under a lock; tenant databases in the
  background, their tenants get 503 until done); with it, `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` creates the first
  administrator and `AUTOXIDE_STARTUP_TASKS` loads reference data. With several servers keep `migrate up` per
  deployment.
- Data lives in the volume `autoxide-data` (`/var/lib/autoxide/data`); without it, data dies with the container.
- Publish as `-p 127.0.0.1:8080:8080` behind a reverse proxy ([A.4](#4-put-it-on-the-internet)); plain `-p 8080:8080`
  listens on every interface. More settings in `autoxide.env` (`NAME=value`, no quotes).
- Update (mount `/var/lib/autoxide/backups` for the backup `upgrade` takes):

  ```bash
  IMAGE=autoxide:<new version>
  docker build -t $IMAGE https://github.com/thuongtamduy/autoxide.git#v<new version>
  $RUN -v autoxide-backups:/var/lib/autoxide/backups $IMAGE upgrade
  docker rm -f autoxide
  docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
    -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve
  ```

- Back up into a mounted directory owned by uid 10001 (otherwise `permission denied`; a path not on a volume
  vanishes with the container, and `backup` warns); restore into a new volume before starting:

  ```bash
  mkdir -p backups && sudo chown 10001 backups
  $RUN -v "$PWD/backups:/backups" $IMAGE backup "/backups/$(date +%F)"
  $RUN -v "$PWD/backups:/backups" $IMAGE restore /backups/2026-11-11
  ```

## Building from source

- [Rust](https://rustup.rs) (`rustup` installs the toolchain pinned in `rust-toolchain.toml`) and a C compiler (SQLite,
  libwebp and AWS-LC, the TLS crypto library, are bundled; Debian/Ubuntu: `sudo apt install build-essential`). Working
  on the code, tests and the gate: [`CONTRIBUTING.md`](../.github/CONTRIBUTING.md).
- The first build (`cargo build --release` or `docker build`) takes 20 minutes to over an hour and needs at least 4 GB
  of memory (8 GB comfortable; raise Docker Desktop's limit if the build is killed).
- Behind a company proxy: `cargo` and `rustup` read `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`; `docker build` does not
  inherit them — pass `--build-arg HTTPS_PROXY=… --build-arg HTTP_PROXY=… --build-arg NO_PROXY=localhost,127.0.0.1`, or
  set `proxies` in `~/.docker/config.json` (also covers `docker compose build`). A proxy that inspects HTTPS with its
  own certificate breaks downloads inside the build: build on a machine outside it and move the image
  (`docker save` / `docker load`, or your own registry).

## Moving from SQLite to PostgreSQL

Create an empty PostgreSQL database, stop the server, copy (every migration first, then all data in one
transaction), then set `DATABASE_URL` to that URL and start:

```bash
sudo systemctl stop autoxide
cd /var/lib/autoxide
printf '%s' 'postgres://autoxide:<password>@db.example.com:5432/autoxide' \
  | sudo -u autoxide autoxide copy --to-stdin
```

Files stay where they are. To move them to S3 too: back up, set the S3 settings, restore into a new database.

## Checklist before going live

- [ ] `AUTOXIDE_AUTH_TOKEN_SECRET` and `AUTOXIDE_SECRET_KEY` set, long and random, kept outside the backups
- [ ] TLS at a reverse proxy; port 8080 not reachable from the internet; `AUTOXIDE_HTTP_CLIENT_IP_HEADER` set
- [ ] SMTP configured (password reset, email verification)
- [ ] Backups scheduled and copied to another machine; a restore tried once
- [ ] `/health/ready` and the [alerts](OPERATIONS.md#monitoring) watched
- [ ] A breach process in place: the report is due 72 hours after detection ([RUNBOOK](RUNBOOK.md#personal-data-breaches))
- [ ] `autoxide doctor` passes
