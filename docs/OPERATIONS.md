# Operating Autoxide

Configuration and operations after [installing](DEPLOY.md). Incidents: [`RUNBOOK.md`](RUNBOOK.md). Every setting, with
its default: [`.env.example`](../.env.example); `autoxide config` shows the current values (secrets hidden) and every
problem at once; `autoxide doctor` checks the whole installation.

- [Settings worth knowing](#settings-worth-knowing)
- [Secrets and key rotation](#secrets-and-key-rotation)
- [Reverse proxy and client addresses](#reverse-proxy-and-client-addresses) · [CDN](#a-cdn-in-front-of-autoxide)
- [Running several servers](#running-several-servers) · [Kubernetes](#kubernetes) ·
  [Updating without dropping requests](#updating-without-dropping-requests)
- [Upgrading and rolling back](#upgrading-and-rolling-back)
- [Backups and recovery](#backups-and-recovery) · [RPO and RTO](#recovery-objectives-rpo-and-rto)
- [Files](#files): [S3 uploads](#uploads-straight-to-s3), [virus scanning](#virus-scanning-of-uploads)
- [Tenants](#tenants): [settings](#settings-and-state-of-each-tenant), [domains](#custom-domains-of-tenants),
  [accounts](#accounts-of-a-tenant), [moving](#moving-a-tenant-to-another-database),
  [splitting and merging](#splitting-a-branch-into-its-own-tenant-and-merging-tenants)
- [Monitoring](#monitoring)

## Settings worth knowing

The stable settings (names, meaning and defaults covered by the [compatibility policy](COMPATIBILITY.md#configuration)).
Every other setting is advanced and may change in a minor release; all are in [`docs/config.json`](config.json) with
their tier.

| Setting | What for |
| --- | --- |
| `DATABASE_URL` | `sqlite://data/autoxide.sqlite` (default) or `postgres://user:password@host:5432/db` |
| `AUTOXIDE_MODULES` | `official` (default), `core`, `all`, names to add, `-name` to leave out; experimental modules must be named ([MODULES.md](MODULES.md)) |
| `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_SECRET_KEY` (+ `…_PREVIOUS`) | [Secrets](DEPLOY.md#secrets); [rotation](#secrets-and-key-rotation) |
| `AUTOXIDE_HTTP_PUBLIC_URL` | Address the internet reaches the API at; needed for links in mail |
| `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, `AUTOXIDE_HTTP_TRUSTED_PROXIES` | [Client addresses](#reverse-proxy-and-client-addresses) |
| `AUTOXIDE_HTTP_CORS_ORIGINS` | Other origins allowed to call the API (tenants' verified domains need not be listed: [domains](#custom-domains-of-tenants)) |
| `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` | Send mail ([guides/mail.md](guides/mail.md): bounces, suppression) |
| `AUTOXIDE_FILES_S3_BUCKET` and `AWS_…` | Files in S3 or compatible ([uploads](#uploads-straight-to-s3)) |
| `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL` | Mail links to your own pages |
| `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` | Passkey sign-in for your domain |
| `AUTOXIDE_PROCESS_ROLE` | `api` / `worker`: API and background work in separate processes |
| `AUTOXIDE_HTTP_METRICS` with `AUTOXIDE_HTTP_METRICS_ADDRESS` | Prometheus `/metrics` on its own address ([monitoring](#monitoring)) |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Traces to an OpenTelemetry collector (OTLP/HTTP, `http://` or `https://`) |
| `AUTOXIDE_LOG_LEVEL`, `AUTOXIDE_LOG_FORMAT` | What to log and how ([logs](#logs)) |

## Secrets and key rotation

| Key | Routine rotation | Leaked |
| --- | --- | --- |
| `AUTOXIDE_AUTH_TOKEN_SECRET` | New value in it, old in `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` (comma-separated), restart every server; remove the old after `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS` (15 min) | [RUNBOOK](RUNBOOK.md#a-key-leaked) |
| `AUTOXIDE_SECRET_KEY` | New value in it, old in `AUTOXIDE_SECRET_KEY_PREVIOUS`, restart every server, `autoxide keys rotate-kek` (if a key store is used), `autoxide secrets reseal`, back up the key store; remove the old once `secrets reseal` reports that no stored value needs it ([below](#rotating-the-root-key)) | [RUNBOOK](RUNBOOK.md#a-key-leaked) |

Setting `AUTOXIDE_SECRET_KEY` for the first time on a server that ran without it: set it on every server and restart
(the key kept in the database still opens what it encrypted, and verifies tokens and webhook URLs made with it), then
run `autoxide secrets reseal` (encrypts stored secrets again) and `autoxide keys rotate-kek` (wraps keys again).
Then run `autoxide secrets remove-generated-key`: it removes the generated key from the database, or names the tables
and files that still need it and keeps it. Keyed hashes, unsubscribe links and signed links made with it stop matching
(the command lists them), so run it once that is acceptable. Restart every server afterwards; backups made before still hold the old key, and provider webhook URLs made with it stop working: copy them
again into each provider's page (`GET /api/v1/kernel/connections/webhooks`). After that, without `AUTOXIDE_SECRET_KEY` every use
of the root key fails (`kernel.secret_key_required`, `autoxide doctor` reports it) instead of generating a key that
opens nothing. Without `AUTOXIDE_SECRET_KEY`
(development only), or while the generated key is still in the database, a database backup alone opens the stored
secrets and the IP hashes; `autoxide doctor` warns.

### Rotating the root key

`autoxide secrets reseal` encrypts again, in batches, every secret an old key encrypted: the columns each module
declares as sealed (`Relocation::sealed`) and the placement connection URLs, in every database. It is safe to run again
and while servers serve. It then reports, for each key of `AUTOXIDE_SECRET_KEY_PREVIOUS`, whether a stored value still
needs it (a value outside the declared columns, a key `autoxide keys rotate-kek` has not wrapped again); keep the old
key while it does. After removing it, links and short-lived tokens signed with it (upload and download links, form
tokens) stop working before their expiry, and lookups by keyed hashes made with it no longer match: the `mail`
message log (filter by address, bounce reports, personal data export) and its blocks for mail with a private recipient,
privacy requests. Keep an old key at least as long as those rows live: `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` (90 days
by default) for the mail log, `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` (365) for the blocks, and at least 7 days for mail
dedupe keys (kept that long after a job completes). The address's next hard bounce
writes a block under the current key that starts from the old block's count; a block at the limit stops private mail
before it is sent, so it stays only under the old key until it expires. While servers restart one by one, a server
that does not have the new key yet neither sees nor releases blocks written under it, and its mail dedupe keys do
not see jobs queued under the new key (the other way round works). A privacy data subject gets its hash renewed with the current key
when it is resolved again (staff or a module registering it, `POST /subjects/resolve`) or asks for a request link by
email; read-only lookups (consent checks) do not renew it, and subjects not renewed meanwhile are lost with the key.
Subjects without an account have no retention period and nothing counts how many still use the old key, so while
`privacy` keeps such subjects, keep the old key in `AUTOXIDE_SECRET_KEY_PREVIOUS` for as long as they may come back.
Mail dedupe keys (a copy's address, a mail with a private recipient) made with an old key still stop the same mail
queued again while the old key is configured. A value no configured key opens stops the command with `kernel.reseal_unknown_key` or
`kernel.reseal_unreadable`, naming the table, column and row.

Order matters: set the new `AUTOXIDE_SECRET_KEY` on every server and restart them all **before** running `reseal`.
A server still running with only the old key keeps sealing new values with it; `reseal` refuses nothing for that,
but its report of old keys (and `autoxide secrets remove-generated-key`) finds such values: run `reseal` again then.

Once a `reseal` run succeeds and, checked again after its pass, every declared value is encrypted with the current key,
each old key (`AUTOXIDE_SECRET_KEY_PREVIOUS`, a key generated earlier in the database) is marked retired in the
database; the command lists them. A run that stops on an error or on a tenant move marks nothing; a run that finds
values another key sealed during its pass names those columns, marks nothing and exits with an error (restart that
server with the current key, run `reseal` again). A value an old-key server writes in the instant between that check and
the marking still gets through: the old key keeps opening it from `AUTOXIDE_SECRET_KEY_PREVIOUS`, and its report of old
keys finds it. An old key still opens and verifies what it made from `AUTOXIDE_SECRET_KEY_PREVIOUS`;
it can no longer be the current key: a server that starts with a retired key as `AUTOXIDE_SECRET_KEY` (or with it unset,
when the retired key is the generated one) refuses to start with `kernel.secret_key_retired`, `autoxide doctor` reports
it, and every other command refuses to use it (`reseal` and `remove-generated-key` too: a shell that still holds the
old value changes nothing). A server already running when the mark is set keeps its key until it restarts. With
`AUTOXIDE_MIGRATE_ON_START`, schema migrations run before the server checks its key; data upgrades that need the key
refuse with the same error, are not recorded as applied, and run at the next start with the current key.

To return to an old key on purpose: set it as `AUTOXIDE_SECRET_KEY` with the newer key in
`AUTOXIDE_SECRET_KEY_PREVIOUS`, run `autoxide secrets reinstate-key` (lifts its mark), then `autoxide secrets reseal`
(encrypts every stored secret with it and retires the newer key). Two `reseal` runs with the keys swapped never retire
both keys: the one that finishes second fails with `kernel.reseal_superseded` and marks nothing; run `reseal` again with
the key that won.

### Keys for encrypted data and the audit log

- **Audit chain.** Each tenant's audit log is an HMAC chain keyed per tenant (table `kernel_data_keys`, wrapped with
  the installation key from `AUTOXIDE_SECRET_KEY`). Edits, deletions and insertions show in `autoxide doctor`
  (`audit.chain`). Nothing to configure. It does not catch an older chain head restored with later entries deleted:
  for that, add checkpoints.
- **Checkpoints.** `AUTOXIDE_AUDIT_ANCHOR_DIR` = a directory database writers cannot rewrite (another machine, a
  write-once mount). Every 15 minutes each tenant with new entries gets a checkpoint signed with its Ed25519 key, one
  file each, never overwritten. `doctor` compares with the newest and reports entries without a checkpoint after
  45 minutes; `autoxide task audit.verify_anchors` compares with all. A connector module can replace the directory.
- **Tenant keys** (field encryption of sensitive personal data, rolled out per module): `AUTOXIDE_KEY_STORE` = an
  absolute path outside the database and its backups (`0700`, files `0600`), shared by every server. The database
  keeps only a check value.

```sh
autoxide keys init     # creates missing tenant keys; never replaces one. Run again after creating tenants
autoxide keys status   # per tenant: ready / missing / destroyed
```

- `keys init` stops with `tenant_provisioning_busy` at a tenant that is being erased: run it again once that is over.
- A key the database knows but the store lacks is an error (`db.tenant_key_missing`); a new key is never made in its
  place.
- Back up the key store apart from the database (other place, other credentials). A restore needs a key store backup
  **as new as or newer than** the database backup, and the `AUTOXIDE_SECRET_KEY` that wrapped it. Keep key store
  backups no longer than deleted tenants' data must be kept: erasing a tenant destroys its key.
- Losing the key store (or its `AUTOXIDE_SECRET_KEY`) loses the data under those keys. Losing the audit key loses the
  ability to verify the log, not the entries.

## Reverse proxy and client addresses

Basic setup: [DEPLOY.md A.4](DEPLOY.md#4-put-it-on-the-internet).

- **Compression.** Autoxide compresses JSON and text (gzip or brotli). If the proxy or CDN does too,
  `AUTOXIDE_HTTP_COMPRESSION=false`.
- **Several proxies.** Each proxy appends the address that connected to it to `X-Forwarded-For`; earlier entries can
  be forged. `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` = number of your proxies a request passes (default `1`). Example:
  browser → CDN → website server (e.g. Next.js, must forward `X-Forwarded-For`) → Caddy → Autoxide gives
  `browser, CDN, website-server` and a count of `3`. None of the counted proxies may be reachable directly.
- **Proxies reachable from the internet** (or several paths): set `AUTOXIDE_HTTP_TRUSTED_PROXIES=10.0.0.0/8,
  198.51.100.0/24` instead of a count. The header is read only from those addresses; the last address not in the list
  is the client. Keep the CDN's published ranges current.
- **Connections per address.** `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (default `256`, `0` = off) counts open
  connections by the address that connected (one IPv4 address or IPv6 /56), never by a header, and closes the ones
  over it at once (`http_connections_refused_total`). Behind proxies every connection comes from a proxy: addresses in
  `AUTOXIDE_HTTP_TRUSTED_PROXIES` are not counted; with only a proxy count, raise the limit above what the proxies
  open or set `0` and limit connections per client at the outermost proxy. A new connection must send its first byte
  within `AUTOXIDE_HTTP_FIRST_BYTE_SECONDS` (default `10`).
- **Drop the client's forwarding headers.** From a trusted proxy, `Forwarded: host=…` wins over `X-Forwarded-Host` to
  choose the tenant. The outermost proxy must drop `Forwarded` and overwrite `X-Forwarded-For` / `X-Forwarded-Host`
  (Caddy: `header_up -Forwarded` in `reverse_proxy`).

### A CDN in front of Autoxide

Public reads (`/api/v1/address/…` and module routes using the kernel's public cache) answer `Cache-Control: public,
max-age=0, s-maxage=60, stale-while-revalidate=300`, an `ETag` and `Vary: Accept-Language, Accept-Encoding, Origin,
autoxide-tenant`. `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` sets `s-maxage` (default `60`, `0` = always revalidate). A request
with `Authorization` or a cookie gets `private` / `no-store`; writes are never cached. Set the CDN to:

- respect origin cache headers (Cloudflare: "Use cache-control header if present"; CloudFront: minimum TTL `0`);
- never cache a request with `Authorization` (check no rule overrides `private`);
- include the host in the cache key; forward `Accept-Language`, `Origin` and `autoxide-tenant`.

## Running several servers

PostgreSQL only (SQLite allows one process). Servers share only the database and S3; each job runs once. Same
`AUTOXIDE_AUTH_TOKEN_SECRET` and `AUTOXIDE_SECRET_KEY` everywhere. Scale separately with `AUTOXIDE_PROCESS_ROLE=api` and
at least one `worker`. Capacity and what is tested: [`CAPACITY.md`](CAPACITY.md).

Rate limits count per process: N servers give a client N times its limit. `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database`
shares the per-API-key limit (lots of a quarter of `AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST`, so at most one lot per
server over the limit per minute). The per-address limit stays per process.

### Reads through a read-only role

`DATABASE_READ_URL` (PostgreSQL) sends reads to a replica or the primary. Read connections are already
`default_transaction_read_only`; to make the database itself refuse writes, connect them as a role that cannot write
(run on the primary as the database owner; a streaming replica copies it):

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

Keep `DATABASE_URL` on the owner role. `permission denied for table …` on a read: a table made by another role; rerun
the `GRANT SELECT ON ALL TABLES` line.

### Kubernetes

[`deploy/kubernetes/autoxide.yaml`](../deploy/kubernetes/autoxide.yaml): an upgrade `Job`, a two-pod `Deployment`, a
`Service` and an HTTPS `Ingress`; commands to create the secret, apply and update are at its top.

- PostgreSQL outside the file; files on S3, mail on SMTP: pods keep nothing on disk.
- Secrets in a Kubernetes `Secret` (`kubectl create secret`), never in the file.
- The `Job` runs `autoxide upgrade --backup recent --backup-max-age-hours 30`: it relies on scheduled backups and
  refuses without a good one from the last 30 hours. Pods refuse to start while a migration is pending, so old pods
  serve until the `Job` ends.
- Probes, a 15-second drain and `terminationGracePeriodSeconds: 60` give rolling updates without dropped requests.
- `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database`; `AUTOXIDE_HTTP_CLIENT_IP_HEADER` with `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT=1`
  (the ingress controller), and a `NetworkPolicy` that lets only the ingress controller reach the pods, so no other pod
  can forge the header. `AUTOXIDE_HTTP_TRUSTED_PROXIES=<pod CIDR>` is the alternative: it also trusts `Forwarded` /
  `X-Forwarded-Host` from that range, and ingress-nginx does not remove a client's `Forwarded` by default, so use it only
  when the ingress strips both (see [Reverse proxy](#reverse-proxy-and-client-addresses)).
- The first administrator comes from `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` / `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` (in the
  `Secret`); without them a fresh install has no account. Change the password after the first sign-in. The reference
  data (provinces) is imported by a worker shortly after start (job `address.import_bundled`);
  `AUTOXIDE_STARTUP_TASKS=address.import` loads it before the first request.
- Pods run as `10001` without extra privileges.
- Separate workers: copy the `Deployment` with `AUTOXIDE_PROCESS_ROLE=worker` (no `Service`), set `api` on the first.

### Updating without dropping requests

On `SIGTERM`:

1. **Drain** `AUTOXIDE_HTTP_DRAIN_SECONDS` (default `0`): requests still served, `/health/ready` answers `503`
   `shutting_down`, `/health/live` stays `200`.
2. **Stop**: no new connections; requests get `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` (default `30`) to finish. Jobs get the
   same deadline (at least 5 s after requests); still-running jobs are stopped and made due again within 5 s.

Behind a load balancer:

- Readiness check on `/health/ready`, liveness on `/health/live`.
- Drain longer than the balancer needs to drop a server (interval × failures: 5 s × 2 → `15`).
- Grace before kill ≥ drain + shutdown + 10 s (Compose `stop_grace_period`, Kubernetes
  `terminationGracePeriodSeconds`, systemd `TimeoutStopSec`): `55s` for 15 + 30. `compose.yml` sets `45s` (no drain).
- Start new servers, wait for `200` on `/health/ready`, then stop the old ones.

One server without a balancer: keep drain `0`.

## Upgrading and rolling back

### Upgrading with one command

`autoxide upgrade`, run with the new release's binary before its servers start:

1. **Checks** the installed release (from applied migrations): refuses one older than it supports, or a database of a
   newer release (`kernel.database_newer`); lists manual steps of releases in between — do each, rerun with
   `--confirm <id>`. Releases that add no migration leave the database unchanged, so `from` is the newest release with
   the same migrations: it can be a patch release after the one you ran.
2. **Backs up** (like `autoxide backup --all`) the main database and every tenant database with pending migrations,
   with files, into `--backup-dir` (default `backups/upgrade-<from>-to-<to>-<time>`; in a container, a volume). Backup
   fails → nothing migrated. It refuses an unreadable or empty tenant database (wrong address, unmounted volume) and a
   turned-off module that still holds data.
   - `--no-backup`: only with another way back (point-in-time recovery, volume snapshot).
   - `--backup recent`: no new backup; requires a good scheduled backup newer than `--backup-max-age-hours` (24) with
     its files still in storage; listed as `recent_backups`, kept 30 days regardless of `AUTOXIDE_BACKUP_KEEP`.
     Scheduled backups hold no uploads unless `AUTOXIDE_BACKUP_INCLUDE_FILES=true`: keep your own copy of the storage.
   - `--leave-out-unowned`: back up without tables no module of this build owns.
   - `--keep N`: after every database is upgraded, delete all but the newest `N` `upgrade-…` backups in `backups/`
     (this run's included). Only folders of that name that hold a `backup.json` are touched; not allowed with
     `--backup-dir`. Without it old backups stay until you delete them.
   - A **new install** (empty database: no migrations applied) takes no backup. If `backups/` already holds `upgrade-…`
     folders the report warns: an empty database after a PostgreSQL major version change, an unmounted volume or a wrong
     `DATABASE_URL` looks exactly like a first install.
3. **Migrates** the main database, then tenant databases, `--parallel` at a time (1–16, default 2; 1 on SQLite). A
   failing tenant database does not stop the others. Recorded as a migration run of kind `upgrade`
   (`GET /api/v1/kernel/placements/migrations`).
4. **Runs `doctor`** and prints a report with the way back.

| Option / output | Meaning |
| --- | --- |
| `--dry-run` | Prints the plan, only reads; current servers keep serving |
| `--json` `outcome` | `up_to_date`, `planned`, `done`, `partial`, `failed`, `refused`; also `from`, `to`, `backup`, `recent_backups`, `parallel`, `databases` (`pending`, `applied`, `error`), `doctor_failed`, `rollback`, `earlier_backup`, `pruned_backups` (`--keep`) |
| exit 0 / 1 / 2 / 3 | done or nothing to do / refused or main database failed / invalid configuration / main done, some tenant databases failed |

Rerunning continues where it stopped (new backup only of databases still behind). What to do per outcome:
[RUNBOOK](RUNBOOK.md#an-upgrade-failed-or-went-wrong).

### Two versions at once

During a rolling update old and new servers share the database, so schema changes go **expand** (add nullable or
defaulted columns and new tables; write both shapes) then, in a later release, **contract** (drop the old shape).
Run `autoxide migrate up --all` (main, then every tenant database) before starting new servers, then replace old ones
as in [Updating without dropping requests](#updating-without-dropping-requests).

A 0.x release may drop what the previous one still reads. Its upgrade notes then say so: stop every old server and
worker before upgrading. 0.10.0 is one: no 0.9 server may run on an upgraded database.

### Migration locks

One process migrates at a time, with two locks: main database (`migrate up`, `AUTOXIDE_MIGRATE_ON_START`) and tenant
databases (`migrate up --all` takes it after the main one; background runs and tenant moves take only it).

- PostgreSQL: advisory locks on their own connection. A proxy or failover that cuts it drops the lock; the run stops
  before the next tenant database (rerun). Use PgBouncer in session mode, or connect directly.
- SQLite: files `.migrate-lock`, `.placements-lock` next to the database; in-memory SQLite has none.
- `migrate up --all` holds the main lock while it waits (up to 15 min) for the tenant lock; servers with start-up work
  wait too.

### Rolling back to an earlier release

`autoxide rollback --to X.Y.Z`, with the binary of the release you leave (only it can revert its migrations;
keep that binary or image until you no longer need the way back, or build it again from its tag):

1. `--dry-run`: per database, migrations to revert, tables / columns dropped with row counts, rows deleted. SQLite works
   on a copy next to the database (needs that much free space); PostgreSQL runs the reverts in a rolled-back
   transaction holding locks up to `--lock-timeout-seconds` (2) — run at low load.
2. Stop every server and worker; back up if data would be dropped.
3. `--yes` (plus `--accept-data-loss` when data is dropped). Tenant databases first, main last; a failure leaves main
   unchanged — fix and rerun.
4. Start the servers of `X.Y.Z` (the binary or image you kept, or a new build of tag `vX.Y.Z`:
   [DEPLOY](DEPLOY.md#building-from-source)).

Migrations of modules your own binary adds are left alone (`--revert-untracked` reverts them). A contract migration
refuses; the changelog lists them in the upgrade notes, and the way back is the pre-upgrade backup. Before rolling back
past the release that added `kernel_event_deliveries`, let `events_pending` reach 0 (per-module retries are lost).

### Knowing a new release is out

`autoxide doctor` reports `update` (a warning) after one HTTPS request to the project's GitHub `/releases/latest` (3 s
max, no redirect, `User-Agent: autoxide`, nothing about your installation sent). `serve` never checks.
`AUTOXIDE_UPDATE_CHECK=false` turns it off.

## Backups and recovery

`autoxide backup <dir>`: a consistent snapshot of the database (as a SQLite file) and of every stored file, taken while
the server runs. Restore with `autoxide restore <dir>` into an empty database. PostgreSQL and SQLite restore into each
other.

- **Several tenants.** The backup holds the main database and the shared file storage. `--all` adds every placement
  with its own storage under `placements/<name>/`; `backup.json` of the main database is written last, so a failed
  placement means an incomplete directory (delete, rerun). To bring a placement back: restore main first if lost,
  create an empty database at the placement's address, stop the service, then `autoxide restore <dir> --placement
  <name>` (same name and id; its tenants get 503 meanwhile). Main restored from an older backup than its placements lacks
  the accounts made since (what their owners left in other tenants [stays](PRIVACY.md#people-whose-account-is-gone)) and has back those
  deleted since: delete them again. It does not know of a split or merge done since either: which tenant is below which is as before, while the
  rows are where the run took them. Restore the placements of the tenants involved from the same backup, and start with the module `privacy`
  left out until that is done. No command restores one tenant into a live database:
  [RUNBOOK](RUNBOOK.md#restoring-one-tenant-from-a-backup).
- **Checking a backup.** `backup.json` records the SHA-256 of `database.sqlite` and of every file. `autoxide backup
  verify <dir>` checks them without a database or configuration (and every placement of an `--all` backup); it exits
  with status 1 naming the first missing, extra or damaged file. Run it after copying a backup off-site, and on the
  copy you are about to restore. A backup made before checksums were recorded is checked for its file count and size
  only, and the command says so.
- **Refusals.** `restore` checks the whole backup first (release, modules, files and their checksums, with the same
  check as `backup verify`), so a refusal leaves the target empty. A stop half-way (disk full) leaves part: drop and recreate the database, rerun. Do not add files to the
  directory (even `.DS_Store` under `files/` makes it refuse).
- **Versions.** A backup keeps its source schema: back up before upgrading; the same or a newer release restores it,
  an older one refuses. A backup without a migration list in `backup.json` needs a build with every module the source
  had.
- **Modules.** A turned-off module that still has data stops the backup (it names the setting). Tables no module owns
  stop it too: install their module, drop them, or `--leave-out-unowned` (listed under `left_out`). Tenant settings of
  a removed module stay: `autoxide tenant settings prune --dry-run`, then without `--dry-run`.
- Keep `AUTOXIDE_SECRET_KEY` apart from the backups; without it the encrypted secrets inside cannot be read.

### Scheduled backups

Every process running background work backs up each database it handles every `AUTOXIDE_BACKUP_INTERVAL_HOURS` (24;
`0` = off) into the `files` storage under `kernel/backups/<database>/<id>/`, keeping the newest `AUTOXIDE_BACKUP_KEEP`
good ones (7). Each is `backup.json`, `database.sqlite` and, with `AUTOXIDE_BACKUP_INCLUDE_FILES=true`, `files/`. Their
`backup.json` records checksums like a manual backup's.

- They share storage with the uploads: copy the bucket or directory elsewhere (bucket replication, nightly `rclone
  sync`).
- Runs are recorded in `kernel_backups` (status, size, error, `left_out`). Unowned tables are left out with a warning
  instead of failing. `doctor` warns when no good backup is newer than two intervals. Metrics:
  `backup_last_success_timestamp_seconds`, `backup_runs_total`, `backup_duration_seconds`, `backup_size_bytes`,
  `backup_left_out_tables`.
- Backups hold personal data; data erased on request stays in older backups until rotated out
  (`AUTOXIDE_BACKUP_KEEP` × interval): say so in your privacy notice. Keep the storage private and in the country the
  data must stay in. Records with legal retention belong in module tables, not rotated backups.
- A SQLite backup grows the `-wal` file until it ends: plan disk space.

### Restoring, step by step

CI practises this (`dien_tap_backup_restore_roi_khoi_dong`); practise it yourself too.

1. **Get the directory.** Scheduled: copy `kernel/backups/<database>/<id>/` out (S3: `aws s3 cp --recursive
   s3://<bucket>/kernel/backups/main/<id>/ ./restore/`), choosing the newest `succeeded` row of `kernel_backups`. Manual:
   the directory as is. Only backups you made. `autoxide backup verify <dir>` tells a complete copy from a damaged one.
2. **Empty target**: a new database (`createdb`, or a SQLite path that does not exist), empty file storage, the same
   `AUTOXIDE_SECRET_KEY` as at backup time.
3. **Stop the servers** on the target; `autoxide restore <dir>` with the target's `DATABASE_URL` and storage settings.
   It migrates, copies every table and file, and refuses a database that already has Autoxide tables.
4. **Check**: `autoxide migrate up --all` (multi-tenant), `autoxide doctor`, `autoxide serve`; `/health/ready` is `200`
   and an administrator can sign in.
5. **Placements**: `autoxide restore --placement <name> <dir>` as above.

### Encrypted off-site backups

Encrypt before a backup leaves the machine, e.g. with [age](https://age-encryption.org) (private key kept offline):

```bash
age-keygen -o backup-key.txt            # once; keep backup-key.txt offline, apart from the backups
age-keygen -y backup-key.txt            # prints the public key, age1…
autoxide backup "backups/$(date +%F)"
tar -C backups -c "$(date +%F)" | age -r age1… > "autoxide-$(date +%F).tar.age"
# restore: decrypt, check, then "Restoring, step by step"
age -d -i backup-key.txt autoxide-2026-11-21.tar.age | tar -x -C restore/
autoxide backup verify restore/2026-11-21
```

### Point-in-time recovery on PostgreSQL

Standard PostgreSQL WAL archiving; Autoxide needs nothing special. Covers the database only: turn on bucket versioning
for files. Each placement needs its own setup.

- **Managed** (RDS, Cloud SQL, Azure…): turn on automated backups with point-in-time recovery and storage encryption;
  restore to a new database, point `DATABASE_URL` at it.
- **Own server**: [pgBackRest](https://pgbackrest.org), base backups and WAL in a bucket, encrypted client-side (check
  the guide of your version):

  ```ini
  # /etc/pgbackrest/pgbackrest.conf
  [global]
  repo1-type=s3
  repo1-s3-bucket=<bucket>
  repo1-s3-endpoint=s3.<region>.amazonaws.com
  repo1-s3-region=<region>
  repo1-path=/pgbackrest
  repo1-cipher-type=aes-256-cbc
  repo1-cipher-pass=<openssl rand -base64 48>
  repo1-retention-full=2

  [autoxide]
  pg1-path=/var/lib/postgresql/19/main
  ```

  ```ini
  # postgresql.conf
  wal_level = replica
  archive_mode = on
  archive_command = 'pgbackrest --stanza=autoxide archive-push %p'
  ```

  S3 keys in `PGBACKREST_REPO1_S3_KEY` / `PGBACKREST_REPO1_S3_KEY_SECRET`. As `postgres`:

  ```bash
  pgbackrest --stanza=autoxide stanza-create
  pgbackrest --stanza=autoxide check
  pgbackrest --stanza=autoxide --type=full backup   # weekly, from cron
  pgbackrest --stanza=autoxide --type=diff backup   # daily, from cron
  # point in time: stop Autoxide and PostgreSQL, then
  pgbackrest --stanza=autoxide --delta --type=time --target-action=promote \
    "--target=2026-11-21 09:59:00+00" restore
  ```

  Start PostgreSQL, `autoxide doctor`, start the servers.

### Recovery objectives (RPO and RTO)

RPO: data you can lose. RTO: time until the service answers again. Measure RTO by practising a restore.

| Setup | Failure | RPO | RTO | Better with |
| --- | --- | --- | --- | --- |
| B / C: SQLite, scheduled backups | disk or machine | up to the backup interval (24 h) + files since the last copy | new machine + restore: minutes for a few GB | interval `1`, encrypted off-machine copies |
| A: PostgreSQL, scheduled backups only | database volume | up to the interval | as above | point-in-time recovery |
| PostgreSQL with point-in-time recovery | bad bulk change, database server | seconds to minutes (`archive_timeout`) | base backup + WAL replay: minutes to an hour | a standby |
| Several servers, PostgreSQL standby | one app server | none | balancer health check: seconds | — |
| | primary database | none (synchronous) or seconds | your failover (often 1–2 min); servers reconnect | — |
| Tenants on their own placement | its database or storage | its backups / PITR | `restore --placement`; only its tenants wait | per-placement PITR |
| Files on S3 | deleted or overwritten files | none with versioning | restore versions | versioning + cross-region replication |

- The RPO assumes scheduled backups are copied off their storage.
- Count fetching `AUTOXIDE_SECRET_KEY` in the RTO.
- Jobs and events waiting at backup time run after restore; outside effects after the backup (mail, partner payments)
  are not undone: check provider dashboards.
- CI drills on SQLite and PostgreSQL: full restore then sign-in (`dien_tap_backup_restore_roi_khoi_dong`),
  `backup --all` + `restore --placement` (`multi_backup_all_roi_restore_placement`), a tenant with its own database and
  storage both lost (`dien_tap_khoi_phuc_khach_co_database_va_kho_file_rieng`).

## Files

### Uploads straight to S3

With files on S3 (or R2), clients `PUT` bytes straight to the bucket (`POST /api/v1/files/uploads`,
[guides/files.md](guides/files.md)): one signed `PUT` up to `AUTOXIDE_FILES_UPLOAD_PART_BYTES`, multipart above.
Browsers need bucket CORS, e.g. on S3:

```json
[{"AllowedOrigins": ["https://admin.example.com"], "AllowedMethods": ["PUT"],
  "AllowedHeaders": ["content-type", "x-amz-checksum-sha256"], "MaxAgeSeconds": 3600}]
```

- The server reads every completed upload back (size, SHA-256, real type); multipart files are checked in the
  background.
- An hourly job removes abandoned uploads; also add a bucket lifecycle rule aborting incomplete multipart uploads
  after a day.
- On disk, the same addresses point at the server (`PUT /api/v1/files/uploads/{id}/parts/{n}?token=…`); each part must
  arrive within `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`. Set `AUTOXIDE_HTTP_PUBLIC_URL` so addresses are absolute.

### Virus scanning of uploads

`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS=host:port` of a [ClamAV](https://www.clamav.net/) daemon (`TCPSocket` on) scans every
new file in the background before it can be downloaded (e.g. `docker run -d -p 127.0.0.1:3310:3310 clamav/clamav:stable`).

| `scan_status` | Download |
| --- | --- |
| `pending_scan` | `409 files.scan_pending` |
| `clean` | allowed |
| `infected` | `409 files.infected`; quarantined, event `files.file_infected`, listed at `GET /api/v1/files/quarantine`; only `files.manage` deletes it (owner gets `409 files.quarantined`) |
| `scan_failed` | `409 files.scan_failed`, after 10 retries (timeout `AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS`, 300) or when the scanner refuses the file; event `files.scan_failed` |
| `unscanned` | allowed (scanning off, or uploaded before it was on) |

**After a merge**, a file the two tenants knew different things about (one had not finished scanning it, or the scan failed there)
is closed (`pending_scan`) and scanned again by itself, within about an hour. So is evidence that still waits for a scan after a
split or a merge and whose original file is not at the same tenant. A scan that failed at both tenants waits for staff. Without a
scanner such a file becomes `scan_failed` once the scan gives up, within about a day; staff scan it again when there is one.

`POST /api/v1/files/{id}/scan` (`files.manage`) scans again. The overview figure `files.blocked_by_scan` counts the
`infected` and `scan_failed` files not yet in the trash. Set clamd's `StreamMaxLength` ≥ `AUTOXIDE_FILES_MAX_BYTES`
(larger files fail at once; clamd caps at 4 GB, and the file must reach it within the timeout). `doctor` checks clamd.

## Tenants

With `AUTOXIDE_TENANCY_MODE=multi`. Platform staff entering a tenant's data, delegation between tenants:
[ACCESS.md](ACCESS.md#3-platform-staff-entering-a-tenants-data). Limits: [guides/limits.md](guides/limits.md).

### Settings and state of each tenant

Tenant settings replace server settings for one tenant:

| Tenant setting | Replaces |
| --- | --- |
| `kernel.public_url` | `AUTOXIDE_HTTP_PUBLIC_URL` in mail links |
| `mail.connection.smtp.url`, `mail.connection.smtp.from` | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` |
| `auth.passkey_rp_id` | `AUTOXIDE_AUTH_PASSKEY_RP_ID`; only a verified domain of the tenant, checked at every use (lost domain → server value, passkeys on it stop working) |
| `<module>.link.<page>` (group `link`) | `AUTOXIDE_…_URL` page addresses: `auth.link.password_reset`, `auth.link.email_verification`, `auth.link.invitation`, `auth.link.login`, `auth.link.email_change_report`; `privacy.link.subject_request` (no server variable: unset, the request-link mail carries the token) |

- `GET /api/v1/kernel/settings` (`?group=connection` for partner connections, `?group=link` for links) lists them;
  `PUT …/settings/{name}` `{"value": "…"}` and `DELETE` with `kernel.settings.manage`. Platform staff:
  `/api/v1/kernel/tenants/{id}/settings` (`kernel.tenants.read` / `kernel.tenants.manage`). Secret values are stored
  encrypted, never shown. Other servers pick up changes within `AUTOXIDE_TENANCY_CACHE_SECONDS` (10).
- **Mail links.** `kernel.public_url` replaces scheme and host of every server page address; a link setting gives a
  whole address (e.g. `https://shop.example/reset-password?token={token}`) and wins. Hosts allowed: multi-tenant —
  `https://`, default port, a domain the tenant has **verified now** or the platform host, else `422`
  (`kernel.public_url_not_allowed`, `kernel.link_host_not_allowed`): verify the domain first. Single tenant — the
  platform host or `kernel.public_url`'s; `https://` except `localhost` / `127.0.0.1`. Every placeholder of the
  description is required, none in the host (`kernel.link_placeholder_missing`, `kernel.link_template_invalid`). Hosts
  are rechecked at each send; a lost domain falls back to the server address with a log warning. Stored values that no
  longer qualify show `problem: kernel.public_url_unverified` / `kernel.link_unverified`.
- **Suspended**: `autoxide tenant suspend|resume <tenant>` or `PATCH /api/v1/kernel/tenants/{id}` `{"status":
  "suspended"}` — every request `403 tenant_suspended`, no new certificates. A tenant whose data is being deleted cannot be
  resumed (`409 tenant_provisioning_busy`), up to 10 minutes after a deletion that stopped half-way.
- **Read-only**: `autoxide tenant read-only|writable <tenant>` or `{"read_only": true}` — reads, sign-in, password
  reset, data export and mail links work, and so does what the law grants at any time: unsubscribing, withdrawing consent,
  deleting one's account or, for staff, an account of someone else, suppressing an address, requests on personal data and handling them,
  the breach register. Other changes get `403 tenant_read_only`, and so do MCP tools that write, except those of the
  breach register and `auth.delete_user` / `auth.delete_end_user`. Approving an AI agent's call is refused too: make the tenant writable for it.
- Both keep jobs, events and retention deletions running. The platform tenant can be neither.
- `GET /api/v1/kernel/tenants` filters: `status`, `read_only`, `placement_kind`, `schema_state`, `near_limit` (≥ 80% of a
  limit); `expand=placement,usage`.

### Custom domains of tenants

A request to a tenant's verified domain reaches it without the `Autoxide-Tenant` header.

1. `POST /api/v1/kernel/domains` `{"domain": "shop.example"}` (`kernel.domains.manage`) → `pending` with a TXT `record`
   `_autoxide-challenge.shop.example` = `autoxide-verify=…`.
2. Create the TXT record; point the domain at the server (`A` / `AAAA`, or `CNAME`).
3. `POST /api/v1/kernel/domains/{id}/verify` → `verified`, or `pending` with `check_error`. Pending domains are checked
   every 10 minutes (never-checked ones first, up to 200 a run) and become `failed` after 7 days.
4. Keep the TXT record: rechecked daily, 3 misses in a row → `failed` (event `kernel.domain_failed`); `failed_checks`
   counts misses; DNS that does not answer is not a miss, nor is a `verify` by hand.

- At most 50 pending domains per tenant: one more answers `409 tenant_domain_pending_limit`. Verify or remove one first;
  until then a `failed` one can only go straight to `verified`.
- Refused: the platform host, IP addresses, `localhost`. One tenant per domain; another may claim it once removed or
  failed. `DELETE /api/v1/kernel/domains/{id}` removes one.
- `PATCH /api/v1/kernel/domains/{id}` `{"org_id": …}` attaches it to a unit of the tenant's tree (`null` detaches; only
  `null` without an organizations module). Event `kernel.domain_updated`; a removed domain answers
  `409 tenant_domain_revoked`.
- **CORS.** `https://<domain>` (exact origin) may call the API from a browser without `AUTOXIDE_HTTP_CORS_ORIGINS`, for
  its own tenant only: a token, header or `Host` of another tenant gets `403 tenant_origin_mismatch`. Defence in depth
  inside browsers, not a boundary. Origins in `AUTOXIDE_HTTP_CORS_ORIGINS` may call for any tenant (a shared platform
  sign-in form on a tenant domain needs its origin listed).
- **TLS on demand** with Caddy, asking `GET /api/v1/kernel/domains/allowed?domain=…` (`200` only for a verified domain of
  an active tenant):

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

  A proxy in front that rewrites `Host` must send the domain in `X-Forwarded-Host` (or `Forwarded: host=…`) and be in
  `AUTOXIDE_HTTP_TRUSTED_PROXIES`. Changes reach every server within `AUTOXIDE_TENANCY_CACHE_SECONDS`.

### Accounts of a tenant

Staff and end users: [guides/authentication.md](guides/authentication.md#staff-and-end-users). Sign-in policy per tenant
(organization settings at the root unit, `PUT /api/v1/organizations/units/{id}/settings/{key}`; only stricter than the
server):

| Setting | Effect |
| --- | --- |
| `auth.staff_registration` | `true` / `false`: self sign-up of staff. Unset: `AUTOXIDE_AUTH_SELF_REGISTRATION` |
| `auth.end_user_registration` | `false` closes end-user sign-up |
| `auth.password_min_length` | 15–128; only raises the minimum of 15 |
| `auth.session_idle_minutes` | 5–525600 minutes; only shortens `AUTOXIDE_AUTH_SESSION_IDLE_MINUTES` (was `auth.session_days`; stored values are converted) |
| `auth.session_max_days` | 1–365; only shortens `AUTOXIDE_AUTH_SESSION_MAX_DAYS` (absolute session lifetime) |
| `auth.sso_only` | `true`: staff sign in only through the tenant's sign-in providers; emergency accounts exempt (step-up to change) |
| `auth.totp_issuer` | Name in authenticator apps (no `:`), instead of `AUTOXIDE_AUTH_TOTP_ISSUER` |

- **Two-step sign-in**: the built-in `admin` role requires it (an administrator without it gets 403
  `mfa_enrollment_required` until they turn it on); the tenant setting `auth.require_mfa=true`
  (`PUT /api/v1/kernel/settings/auth.require_mfa`) requires it of every staff account. Details:
  [ACCESS.md](ACCESS.md#how-a-request-is-decided).
- **Passwords** (NIST SP 800-63B-4): 15–128 characters, not on the built-in list of ~56,000 common or breached
  passwords (offline, case-insensitive); `422` field code `common_password`. No composition rules, no expiry; applies
  when a password is set, including `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` (a bad one stops `serve`).
- **Invitations**: `POST /api/v1/auth/invitations` (`auth.invitations.manage`; only roles whose permissions you hold) or
  `autoxide user invite --email … --role editor`. Link to `AUTOXIDE_AUTH_INVITATION_URL` (`{token}`), valid
  `AUTOXIDE_AUTH_INVITATION_DAYS` (7).
- **Sign-in link**: `AUTOXIDE_AUTH_LOGIN_LINK=true` and `AUTOXIDE_AUTH_LOGIN_LINK_URL`.
- **OIDC** (Google, Microsoft, GitHub, any OpenID Connect): `AUTOXIDE_AUTH_OIDC=true`, then per tenant
  ([guides/oidc.md](guides/oidc.md)). Keep `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS=false` in production; allow
  outbound 443.
- Links and invitations need SMTP and a running worker. Tree depth: `AUTOXIDE_ORGANIZATIONS_MAX_DEPTH` (8).

### Moving a tenant to another database

Each tenant lives on a *placement*: `main` (`DATABASE_URL`) or a database added with `autoxide placement add`. The
platform tenant always stays on `main`.

```bash
printf '%s' 'postgres://autoxide:<password>@db2.example.com:5432/acme' \
  | autoxide placement add acme-db --kind dedicated --url -
autoxide migrate up --all
autoxide tenant move acme --to acme-db --dry-run     # rows per table, files, blockers
autoxide tenant move acme --to acme-db               # in a maintenance window
```

- Placements can also be migrated from the API: `POST /api/v1/kernel/placements/migrations` (`{"dry_run": true}` to
  preview; follow `GET …/migrations/{id}`).
- During the move the tenant answers `503 tenant_maintenance` with `Retry-After`; others are unaffected. The command
  waits for every server to see it (`AUTOXIDE_TENANCY_CACHE_SECONDS`), for requests
  (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`) and running jobs / events to end, copies every row (queued jobs and events
  included) in one transaction, compares counts, switches, deletes the old copy. SQLite and PostgreSQL mix either way.
- Files (`tenants/<id>/`) stay when storage is shared; with a placement's own storage they are copied first and deleted
  from the old at the end.
- `--keep-source` keeps the old copy (jobs and events removed); delete it later with `autoxide tenant purge-copy acme
  --placement main`. Refused while the tenant is moving (`tenant_moving`) or lives there (`tenant_purge_current`). While it
  runs the tenant works, but cannot be moved, seeded again or erased (`tenant_provisioning_busy`, `tenant_erase_provisioning`);
  a command that died frees it 10 minutes later.
- API: `POST /api/v1/kernel/tenants/{id}/move` `{"to": "acme-db"}` is a dry run; `"dry_run": false` starts a job
  (`kernel.tenants.move`; follow the `Location`; MCP `kernel.move_tenant`). One try of the job runs 24 hours at most.
- Ids are unique in a database: a placement where another tenant holds the id of a row of this one (a copy left by a
  split) is refused (`tenant_move_rows_refused`, names the table; the dry run lists it). Such a row written after the
  start ends the move as `aborted` and the tenant works again: use another placement. `tenant_move_rows_left`: the rows
  are what a failed split left there; cancel the run it names again, then move.
- A tenant whose split or merge is not finished cannot be moved (`tenancy.relocation_in_progress`), nor the reverse.
- **Stopped half-way**: nothing is lost. Rerun the same command (resumes), or before the switch `autoxide tenant move
  acme --abort`. `GET /api/v1/kernel/tenants/{id}/moves/{move_id}` shows `state` and `error`.

**A placement's own file storage** (set while it has no tenants and no copy left by a move or split; stored encrypted, keys
never shown):

```bash
printf '%s' "$SECRET_ACCESS_KEY" | autoxide placement storage acme-db \
  --s3-bucket acme-files --s3-region eu-west-1 \
  --s3-endpoint https://<account>.r2.cloudflarestorage.com \
  --s3-access-key-id "$ACCESS_KEY_ID" --s3-secret-access-key -
autoxide placement storage acme-db --dir /var/lib/autoxide/files-acme   # or a directory
```

The bucket must exist. Changing it later is refused while the placement has tenants
(`tenant_placement_storage_in_use`) or an unfinished move goes to or from it (`tenant_placement_storage_moving`), unless
`--force` (same files, e.g. a new key); `--clear` sends new
uploads back to shared storage. Every server must run the `files` module.

### Splitting a branch into its own tenant, and merging tenants

Platform staff split a unit's branch into a new tenant on another database, or merge a tenant into another under a
unit. Ids are kept, so split then merge restores the original rows, except what [would widen access](#before-a-merge).

```bash
autoxide tenant split acme --org <north> --slug acme-north --name "Acme North" \
  --placement acme-north-db --reason "Contract 2026-11: the region becomes its own company" --dry-run
autoxide tenant merge acme-north --into acme --under-org <unit> --reason "…" --dry-run
```

- **Dry run** lists rows per table (move, copy, stay, must run first), blockers and **conflicts** (rows pointing across
  the boundary, unique values the receiver already has). Fix, then run without `--dry-run`.
- Blocker `tenancy.relocation_table_undeclared`: an installed module (turned off included) does not say how the tables it
  names travel, so rows could be lost. Only a new version of that module fixes it (`Manifest::relocation`); so do
  `…_columns_invalid`, `…_parent_invalid`, `…_not_one_per_tenant` and `…_retained_follower`. Such a plan counts no table.
- Warning `relocation_rows_existing`: the receiving tenant already has rows with the same natural key (a name, a code);
  its values stay, the merged tenant's are dropped.
- A merge keeps the receiving tenant's settings: none of the merged tenant's travels, even one the receiving tenant never
  set. The plan names them (warning `relocation_settings_left_out`, never a value): set again what is needed.
- A split leaves the partner accounts (`<module>.connection.…`) with the source tenant (warning
  `relocation_connections_left_out`). Set the new tenant's own right after the run: until then webhooks about its records get
  `503 inbound.not_accepted`, and the provider sends them again.
- `kept` of a table counts rows that go **and** stay: a file both sides use, a category of a unit above the branch. Each
  tenant then has its own.
- `scheduled` of a job queue counts jobs waiting for a later time that go with their record. Warnings
  `relocation_jobs_undeclared` and `relocation_jobs_unnamed` name kinds whose module does not say what they are about: on
  a split they run at the source tenant, on a merge never. Wait for their time, or ask for a newer version of the module.
- Warning `relocation_shared_elsewhere`: rows that go point to rows of another branch, which stay. Fix those rows first if
  the new tenant needs them. Warning `relocation_records_unknown`: rows about records without a UUID stay.
- On a merge a table with one row per tenant (a policy, a state) keeps the receiving tenant's row: action `drop`, warning
  `relocation_rows_dropped`; `combine` means the module folds the two rows into one.
- A split's dry run counts the source tenant's audit entries per distinct subject in the database and adds up the
  subjects that go: about 1 s per million entries on SQLite, 0.5 s on PostgreSQL. A merge's dry run counts with one
  query. A merge that would leave the receiving tenant above `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` webhook endpoints is
  blocked (`webhooks.merge_endpoint_cap`, or `webhooks.merge_endpoint_limit` for its own limit, with how many to delete);
  so is one that would leave it above 50 service accounts (`auth.merge_service_account_cap`). Both are checked again at
  the end of the freeze step — an endpoint or service account created after the plan ends the run as `failed` before
  anything is copied, and both tenants are served again. The webhook check holds while `webhooks` is turned off too.
  The usage of limits (`GET /api/v1/kernel/tenants/{id}/limits`) is counted again from the records: the receiving tenant's
  right after the switch, a split's source tenant once its moved rows are cleaned. Limits of a turned-off module keep
  their old usage until the first upkeep after it is turned back on.
- A merge of two tenants that both hold a module's built-in row (same unique name) needs that module to map the row
  (`relocation_merge_remap` warning in the plan); without it the plan lists a `unique` conflict.
- The receiving tenant of a merge serves until the freeze step, which checks conflicts again (it reads the keys of every
  row going, while both tenants answer 503, so it takes longer on big tenants). A row written since the plan that collides
  stops the run (`tenancy.relocation_conflict_after_plan`) and both tenants serve again: run a dry run to see it. Before
  that check the freeze step waits for the receiving tenant's queued events and due jobs too, as for the merged one: run
  after the merge, they would act on the rows that came with it (an account deleted there may live on in the other tenant).
- Another tenant of the target database may hold a row with the same primary key as a row going (a copy kept when a
  tenant was split), or a value unique across tenants: the plan lists it (`taken`, `unique`). If such a row appears after
  the freeze step, the copy step writes nothing (or rolls back), the run fails with `tenancy.relocation_rows_refused` and
  the tenants serve again: change that row on one side (a dry run lists it), then start a new run.
- Source and target must be different databases (move a tenant first if needed).
- First, while the tenants still serve, data left of people who deleted their account is erased, as the nightly job
  [`privacy.forget_gone`](PRIVACY.md#people-whose-account-is-gone) does: a large tenant takes as long as that job. When
  that is not possible yet (another tenant is being moved, a database does not answer), or a tenant of the run was suspended meanwhile, the
  run stays `planned` with the reason in `error`, nothing changed. A run started through the API tries again every 5 minutes; one started
  with the command stops there: run it again with `--resume`. A run that still waits a day after it was planned becomes `failed`, also one
  the command planned and nobody resumed.
- Right before it freezes the tenants, the run checks again what the plan checked. When something it needs is gone meanwhile (the branch,
  the receiving unit, the slug, a tenant that was erased or moved to the target database) it becomes `failed` and the tenants keep serving.
- Two merges under way that would together put a tenant below itself do not run at the same time: the second waits in
  `planned`.
- A run that is still `planned` does not keep a suspended tenant from being erased; the run then becomes `failed`.
- Tenants answer `503 tenant_maintenance`; queued events and due jobs drain first, on a merge those of both tenants
  (`AUTOXIDE_RELOCATION_DRAIN_SECONDS`, 300, then the run fails and they serve again; those of turned-off modules are marked failed at the source tenant, and wait at
  the receiving one until the module is turned on). Rows copy in one
  transaction; the branch root becomes the new tenant (same id); the switch carries attached domains (on a merge
  every domain; those of the whole merged tenant are attached to the unit it becomes); a merged tenant becomes `merged`. Files are copied; moved audit entries are rewritten into the target chain.
- What moves is declared per module ([`Manifest::relocation`](MODULE_GUIDE.md#splitting-and-merging-tenants)): unit-less personal data stays on split, moves on merge;
  staff with a role in the branch are copied; sessions, subscriptions and counters stay.
- `--reason` is required (a transfer between controllers may need a legal basis); kept in the run and the audit log.
- On a merge the rows of a table with action `stay` are deleted with the merged tenant. Among them are the addresses its
  mail is not sent to (`mail_bounces`: complaints, blocks set by hand): list them with `GET /api/v1/mail/bounces` before,
  and block again at the receiving tenant those that must get no mail.
- A tenant takes part in one run at a time: of two starts, one gets `tenancy.relocation_in_progress`. The id and slug of
  a split's new tenant are taken at the start (a `provisioning` tenant); a run that ends as `failed` gives them back.
- Resume: `autoxide tenant split --resume <id>` (or `merge`); `autoxide tenant relocation-status <id>`.
- **Cancel** before the switch: `autoxide tenant relocation-cancel <id>`, `POST /api/v1/kernel/relocations/{id}/cancel`
  (`kernel.tenants.relocate`) or MCP `kernel.cancel_relocation`. Copied rows and files are deleted at the target, the
  tenants serve again, the run is `failed` with `tenancy.relocation_cancelled`. Refused
  (`tenancy.relocation_not_cancellable`) once the tenants switched, and for a merge once its rows are in the receiving
  tenant (`frozen` with rows copied, `copied`, `verified`): resume it. `tenancy.relocation_in_progress`: a step is running,
  or the process that ran it died less than two minutes ago. To cancel while a step runs, stop the CLI command, or
  every worker (another one would take the job `kernel.relocate` and go on), wait two minutes, then cancel. When the
  target could not be reached or was busy, the tenants serve again all the same and `error` says that copied rows may
  remain there: **cancel the same run again** once the target works, and they are deleted (nothing else changes). If the
  branch was split again meanwhile, to another placement, the answer is `tenancy.relocation_left_copy` with the
  `purge-copy` command to use. A process
  that lost the run commits no row, event or tenant status any more; a file it was writing, or the first data a module
  was seeding for the new tenant, may still land at the target.
- **When a run stops**: a refusal that trying again cannot clear ends the run as `failed` and the tenants serve again;
  another error (a database out of reach) leaves it to be resumed, and the job of the API goes on by itself once it can.
  When the same step keeps failing for an hour while the tenants are out of service, the run ends the same way at the next
  try, by the job or `--resume`. It also ends when the job is out of tries because the server stopped or the time ran out
  in each of them. Exceptions, where the data is or may be at the other tenant: a merge that copied its rows (or stopped
  while it did, until the target database answers), and any run past the switch. Those only go on: repair what `error`
  names, then wait for the next try (at most an hour) or use `--resume`.
- A command closed after it took the tenants out of service: a job carries the run on within minutes. Another job looks at
  every run a day after it was planned; one that never froze its tenants becomes `failed`.
- A version before this one left the new tenant of a failed split behind (`provisioning`, or `abandoned`), and the branch
  could not be split again. Split it again: the run takes the id back.
- **Limits**: one try of the job runs 24 hours plus the drain time at most. Rows copy in one transaction, so a try cut off
  starts the copy again from nothing. On SQLite a split or merge into the main database holds its only write connection
  while the rows copy: other writes wait, then fail as busy. Use a maintenance window.
- API: `POST /api/v1/kernel/relocations` (`kernel.tenants.relocate`; dry run unless `"dry_run": false`; follow
  `GET …/relocations/{id}`). A tenant's administrators ask with `POST /api/v1/kernel/tenant/relocation-requests`
  (`kernel.relocations.request`); staff run it with `"request_id"`. One request makes one
  run: while it goes on, `tenancy.relocation_in_progress`; once it ended (`done` or `failed`),
  `tenancy.relocation_request_closed`: start again without `request_id`.

#### After a split

The dry run lists the first two as warnings.

- **Sign-in providers** (`auth.split_providers_on`, every one by name). The new tenant gets a copy of each, turned on or
  off as it was, so that the people of the branch keep their way in. Whoever runs a provider that is on can still sign
  people in to the new tenant: into accounts linked to it and, where it may create accounts, into new ones. An
  administrator of the new tenant reviews each one (`GET /api/v1/auth/oidc-providers`), then turns off or deletes what
  the new tenant does not trust. First make sure that the people who only sign in through it have another way (a password,
  a passkey, the new tenant's own provider).
- **Bans** (`auth.split_bans_carried`, `auth.split_bans_kept`). A ban binds a person in the whole tenant, whatever unit
  they hold it at. So for people with a role on both sides, a ban held outside the branch comes too, and one held in the
  branch also stays, each at a unit where the person already has a role. From a role that also allows something only the
  bans do so, as the role `<role>-bans`. Take the role from a person to lift the ban (after merging
  back, the `<role>-bans` role too).
- **An administrator.** The role `admin` is held at the root unit of the old tenant only, so nobody has it at the new one:
  `autoxide user create --tenant <slug> --email … --name … --admin`.
- **Settings** of the old tenant, and those set at a unit above the branch, do not come. Set again the ones that restrict
  sign-in first (`auth.sso_only`, `auth.require_mfa`…).
- **Files** go with the records they are attached to. A file only used by records that go leaves the old tenant; one both
  sides use is copied, and each tenant changes or deletes its own; one attached to nothing that goes stays. Public addresses
  and share links given out before keep working for files that left. `files.split_owners_left` counts files whose
  uploader has no account at the new tenant: they have no owner there. `files.split_publications_ended` counts public files
  a record of one side keeps hidden: on the other side they stop being public; publish them again if they may be.
- The history (audit) of a file or shared row that is copied stays with the source: it also tells of the records and people
  that stay.
- `tenancy.relocation_files_missing`: the target's file storage lost files between the copy and the check. Nothing was
  deleted at the source; run the split or merge again.
- Work that comes due while the run is under way waits, and runs once within about 15 minutes after the tenant serves
  again.
- **Unsubscribe links** in mails sent before the split work at both tenants, and what people turned off comes with their
  account.
- Two branches that use the same file or account cannot be split into the same database: the plan of the second lists
  `taken`. Use another placement.
- **Personal data.** The two tenants are separate controllers from now on. Someone who deletes their account, or asks to be
  forgotten, at one of them is not erased at the other, and neither is anyone when a tenant is suspended or erased. The transfer
  agreement the law asks for says who answers these people (Decree 356/2025/ND-CP, Article 7, clause 1, point e); a request
  that reaches the new tenant is carried out there even for someone without an account
  ([how](PRIVACY.md#people-whose-account-is-gone)).
- API keys of the branch stop working (a key names its tenant), and webhooks, record shares and delegations
  stay with the old tenant: set up again what the new one needs.

#### Before a merge

A merge never widens access, recipients or ways to sign in at the receiving tenant. What applied to the whole merged
tenant applies to its branch only (the unit it becomes); what cannot be limited to the branch does not come. The dry run
names all of it:

| Warning | What to do |
| --- | --- |
| `auth.merge_memberships_left_out` | Members of `admin`, and of roles both tenants have that reach the whole tenant or that the receiving tenant shares records with, come without that role. After the merge an administrator of the receiving tenant gives them a role limited to the unit |
| `auth.merge_own_memberships_left_out` | A role that reaches a person's own records (`own`) does not come for an account both tenants have, unless the person has that permission at the receiving tenant: give a role limited to the unit |
| `auth.merge_permissions_left_out`, `…_narrowed` | Roles only the merged tenant has lose permissions that have no unit scope; the others reach the member's unit and the units below it |
| `auth.merge_role_changes_left_out` | Roles both tenants have keep the receiving tenant's permissions, activation rules and two-step sign-in |
| `auth.merge_providers_off` | Sign-in providers come turned off. Before the merge ask the people counted in brackets to set a password or a passkey, or review the provider and turn it on after the merge |
| `auth.merge_identities_left_out` | Links to providers both tenants have do not come: the people counted set a password from a reset email, then link the provider again |
| `auth.merge_emails_unverified` | Accounts only the merged tenant has get no notifications by email, and no provider links to them, until they confirm their email again: `POST /api/v1/auth/users/{id}/email/verification` sends the message. They still sign in as before. Ask them to open the link while signed in: opened without a sign-in it proves only the mailbox, so the password, passkeys, linked sign-ins, phone and identity check the account came with are removed and an email lets the person choose a new password |
| `auth.merge_sso_only` | The receiving tenant has `auth.sso_only`: staff only the merged tenant has cannot sign in until they confirm their email, then sign in through its provider |
| `auth.merge_sign_in_kept` | Accounts both tenants have keep the receiving tenant's password, passkeys, authenticator app, linked sign-ins and phone |
| `auth.merge_accounts_locked` | Such an account turned off at the merged tenant comes without its roles there; one turned off at the receiving tenant stays off: turn it on if the person should work there |
| `auth.merge_invitations_left_out` | Invite again |
| `auth.merge_connections_left_out`, `relocation_shares_left_out` | Delegations and record shares end: set up again what is still needed |
| `files.merge_publications_left_out` | Files both tenants have (copied by an earlier split) that are public at the merged tenant only stay private: publish them at the receiving tenant if wanted. A file its record keeps hidden there, or a virus found there, counts here too |
| `relocation_unit_shares_ended` | Shares of the receiving tenant with units that come back end: share again if wanted |
| `notifications.merge_templates_left_out`, `…_branding_left_out` | Notification templates and branding do not come (they would apply to everyone of the receiving tenant): copy what is still needed before the merge, publish it again after |
| `relocation_jobs_undeclared`, `relocation_jobs_unnamed`, `relocation_jobs_left_out` | The waiting jobs named (mail to try again, for example) never run: do their work before the merge, or ask for a newer version of the module |
| (no warning) | A person with an account at both tenants keeps the notification choices of the receiving tenant, except what they turned off at the merged tenant later than that |
| `notifications.merge_unsent_left_out` | Notifications waiting for a digest or for quiet hours to end are dropped |
| `webhooks.merge_endpoints_narrowed` | Every endpoint of the merged tenant pauses at its next event; tenant-wide ones become endpoints of the unit. Someone of the receiving tenant who manages webhooks there turns each on again |

Two blockers need work at the merged tenant first: `auth.merge_ban_lost` (move what the named roles forbid into a new role
without permissions, held by the same people, or take from them the roles that allow it) and `auth.merge_ban_spreads`
(take the named roles from accounts that have a role at the receiving tenant, together with the roles that allow what they forbid). A
ban the receiving tenant already applies to the same person blocks nothing. Everyone signs in again, apps register again for push notifications, and API keys of the
merged tenant stop working: create new ones.

**Rows attached to a unit outside the tree** (written by older versions) answer 403 / 404 when opened. List and fix:

```sh
autoxide tenant stray-units acme
autoxide tenant stray-units acme --attach-to <unit-id> --table notes_note
```

Tables where the unit grants access (memberships, API key fences, invitations, delegations) are not listed: fix them
through their module's API, as for units that mean more than a label. The target unit must be open to changes and the
tenant active or suspended. One transaction per table; a unique-key clash names the table to fix by hand.

## Monitoring

### Logs

Logs go to stderr: `AUTOXIDE_LOG_FORMAT=text` (default) for people, `json` (one object per line) for collectors.
`AUTOXIDE_LOG_LEVEL` takes comma-separated directives: a bare level (`trace`, `debug`, `info`, `warn`, `error`, `off`)
for everything, and `target=level` for the targets starting with that crate or module path; the longest match wins.
To look into one module without the debug output of the HTTP and TLS libraries:

```sh
AUTOXIDE_LOG_LEVEL=info,autoxide_notes=debug        # module `notes` in detail, everything else at `info`
AUTOXIDE_LOG_LEVEL=debug,hyper=warn,h2=warn,rustls=warn,reqwest=warn
```

Targets are crate names with `_` (`autoxide_kernel`, `autoxide_auth`, …) or module paths (`autoxide_kernel::job`). A
value that does not parse stops the server at start with an error naming the bad directive (`autoxide config` and
`autoxide doctor` report it too). The same filter applies to logs sent over OTLP (`AUTOXIDE_OTEL_LOGS`).

### Metrics and traces

`AUTOXIDE_HTTP_METRICS=true` with `AUTOXIDE_HTTP_METRICS_ADDRESS` (`127.0.0.1:9090` on a machine, `0.0.0.0:9090` in a
container, published to Prometheus only): `/metrics` has no authentication, so `AUTOXIDE_HTTP_METRICS=true` without
`AUTOXIDE_HTTP_METRICS_ADDRESS` stops `autoxide serve` at start with an error that says so (`autoxide doctor` reports it too); `/metrics` is never
served on the public API port. `AUTOXIDE_OTEL_METRICS=true` / `AUTOXIDE_OTEL_LOGS=true` also send
metrics and logs to the OTLP collector.

Traces: `OTEL_TRACES_SAMPLER` (`always_on`, `always_off`, `traceidratio`, and the `parentbased_` forms; default
`parentbased_always_on`) with `OTEL_TRACES_SAMPLER_ARG` (the fraction for `traceidratio`, for example `0.1`) record
only some traces on a busy server; `OTEL_EXPORTER_OTLP_HEADERS` (`api-key=…,tenant=prod`) adds headers, such as the key a
hosted backend asks for, to every export. `OTEL_RESOURCE_ATTRIBUTES` (`deployment.environment.name=prod,service.namespace=shop`)
adds attributes to the resource of every trace, metric and log, to tell environments or regions apart;
`service.name` always comes from `OTEL_SERVICE_NAME`. These are the standard OpenTelemetry variables. Each send (one
HTTP request) times out after 10 seconds; with retries, a batch is given up after about 20 seconds
(`OTEL_EXPORTER_OTLP_TIMEOUT` is not supported). Redirects are never followed.

Readiness: `/health/ready` follows the main database only. A read replica (`DATABASE_READ_URL`) that stops answering
does not take every server out of rotation, and a hanging one cannot slow the probes: a background task asks it every
5 seconds and sets the gauge `database_read_replica_up` (1 or 0) with one warning in the log when it changes; reads that go to the replica fail until it is back, and the alert `AutoxideReadReplicaDown` watches that gauge.

Shipped files:

- [`deploy/prometheus/autoxide-alerts.yml`](../deploy/prometheus/autoxide-alerts.yml): alert rules, each with an `action`
  annotation; what to do: [RUNBOOK.md](RUNBOOK.md#alerts). Add to `rule_files`, route with Alertmanager.
  `AutoxideDown` (`up{job="autoxide"} == 0`) needs the scrape job to be named `autoxide`; `AutoxideNoWorker`
  (`absent(jobs_pending)`) needs at least one scraped process with `AUTOXIDE_PROCESS_ROLE` `all` or `worker`.
- [`deploy/grafana/autoxide-dashboard.json`](../deploy/grafana/autoxide-dashboard.json): Grafana dashboard (Import).

Besides `http_requests_total` and `http_request_duration_seconds`, worker processes update backlog gauges every
`AUTOXIDE_METRICS_BACKLOG_SECONDS` (30), labelled `database` and `module` (past `AUTOXIDE_METRICS_MAX_DATABASE_LABELS`,
50, summed as `other`). With several workers, take the maximum across instances, not the sum. Only processes that run
background work set them (and stop exporting them when they stop), which is what `AutoxideNoWorker` relies on.

| Gauge | Meaning |
|---|---|
| `jobs_pending` | Jobs not done, scheduled included |
| `jobs_oldest_pending_seconds` | Wait of the oldest due job |
| `jobs_dead` | Dead-letter queue (`autoxide jobs failed`) |
| `events_pending`, `events_oldest_pending_seconds`, `events_dead` | Same for events, per subscribing module |
| `database_connections{pool,state}`, `database_connections_max{pool}` | `read` / `write` pools, `in_use` / `idle` |

**One tenant.** Metrics have no tenant label. Logs and spans carry `tenant_id` (JSON logs: `span.tenant_id`; spans
`job`, `event_delivery`, `mcp_tool`; OTLP attribute `tenant_id`): `jq 'select(.span.tenant_id == "<id>")'`.
`GET /api/v1/kernel/ops/backlog` (`kernel.ops.read`) counts waiting work per database and module.

**Traces** follow OpenTelemetry semantic conventions: requests `<METHOD> <route>`, jobs and events `process <kind>`
(`messaging.*`), outgoing calls are client spans (`server.address`, never the URL). Outgoing calls carry
`traceparent` (random ids only); jobs and events keep the `traceparent` of the request that queued them, so they join
its trace. Resource: `service.name`, `service.version`, and `service.instance.id` (a UUIDv7 made at each start), so metrics
from several pods or restarts of one service stay separate series in the collector, the `telemetry.sdk.*` attributes and
those of `OTEL_RESOURCE_ATTRIBUTES`.

**Logs and traces.** With `AUTOXIDE_LOG_FORMAT=json`, a log line written inside an exported span (`OTEL_EXPORTER_OTLP_ENDPOINT`
set) starts with `trace_id` and `span_id`: look a line up in the trace backend without `AUTOXIDE_OTEL_LOGS`. Without a
collector the lines have no such fields.

**Process.** `/metrics` also has `autoxide_build_info{version}` (always 1; compare versions during a rolling update),
`process_start_time_seconds`, and on Linux `process_resident_memory_bytes`, `process_virtual_memory_bytes`,
`process_cpu_seconds_total` (use `rate()`), `process_open_fds` and `process_max_fds` (the soft `LimitNOFILE`), refreshed
every 5 seconds. A steadily rising resident memory, or `process_open_fds / process_max_fds` near 1, is the sign to look at.

**Scraping.** [`deploy/prometheus/scrape-config.example.yml`](../deploy/prometheus/scrape-config.example.yml) has a scrape
job for Docker Compose (`app:9090`) and one for Kubernetes pods; `compose.yml` and `deploy/kubernetes/autoxide.yaml`
already turn the metrics port on (not published outside the Compose network; the Kubernetes NetworkPolicy lets the
`monitoring` namespace reach it).

## Keeping logs

What the law asks, so you can set retention on every place that logs:

- Decree 333/2026/ND-CP (in force 19/08/2026; Official Gazette no. 499, 04/09/2026), Article 16(1) and (6): a business
  that provides services on telecommunications or Internet networks in Vietnam keeps **system logs** that include at
  least the account, login and logout times, IP address, source port of the login and logout, and the log of processing
  the information posted, and must be able to retrieve them for **at least 12 months** (Article 20(3) repeats 12 months
  for logs used to investigate cybersecurity violations). It covers sign-in and processing records, not every HTTP request.
- The audit log holds those records (sign-ins with the client address, changes to data): `AUTOXIDE_AUDIT_RETENTION_MONTHS`
  is at least 12. Keep it, and keep the database backups that hold it for as long as you need to retrieve it.
- The request log (`kernel_request_log`, `AUTOXIDE_REQUEST_LOG_DAYS`, 14 days by default, at most 365) is a diagnostic
  log of the API; the decree does not make it a system log. Raise it to 365 only if you want it to answer an
  investigation too.
- The source port of a connection is known to the process in front of Autoxide, not to Autoxide: when you rely on logs for
  the source port, keep the **reverse proxy / load balancer access log** (client address, port, time) for at least 12
  months, and ship the stderr log of the server (JSON, `AUTOXIDE_LOG_FORMAT=json`) to storage you control with a 12-month
  retention. Docker's default `json-file` driver and `kubectl logs` rotate far sooner.
- Whoever keeps logs must keep them intact (no editing or deletion before the term ends) and be able to hand them to the
  cybersecurity force of the Ministry of Public Security on request.

Reviewed by AI on 17/12/2026 from the full text in the Official Gazette (congbaocdn.chinhphu.vn, no. 499/2026, Articles 16
and 20); not legal advice, and an amending decree would replace it.
