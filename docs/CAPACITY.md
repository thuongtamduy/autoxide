# Capacity and running several servers

**English** · [Tiếng Việt](CAPACITY.vi.md)

How much one Autoxide server carries, when to move from SQLite to PostgreSQL, how many tenants fit on a server, and
what the project tests when several servers share one database. Numbers come from the measurements in
[`docs/BENCHMARKS.md`](BENCHMARKS.md) (in Vietnamese): a release build on a shared 4-core machine, database on the same
machine, PostgreSQL 16 without tuning. Treat them as an order of magnitude for planning, not a promise: your hardware,
data and traffic decide. Measure your own with `scripts/loadtest.sh` before going live.

## One server

| Work (4 cores, 64 connections)               | SQLite            | PostgreSQL        |
| -------------------------------------------- | ----------------- | ----------------- |
| Reads with an access token (`GET /auth/me`)  | ~4,500 requests/s | ~4,000 requests/s |
| A page of 50 rows (`GET /auth/users`)        | ~1,750 requests/s | ~3,000 requests/s |
| A write with its event, same row             | ~1,500 requests/s | ~1,000 requests/s |
| A write of new rows (`POST /files`, 4 KiB)   | ~860 requests/s   | ~1,400 requests/s |
| Log in (Argon2id, by design slow)            | ~150 requests/s   | ~150 requests/s   |

- Measured on 2 December 2026 (the official binary, with jemalloc). The server's own CPU time per request is about
  0.5–0.8 ms for an authenticated read and 1–1.5 ms for a write; `scripts/loadtest.sh` prints it for your machine.
- At idle the server uses about 170 MB of resident memory, half of it the program itself.
- Past saturation the server queues: latency grows with the number of connections, requests do not fail (tested up to
  1,024 concurrent connections, no errors).
- Log-in is slow on purpose (password hashing resists guessing). Machines and AI agents should use API keys instead
  of logging in again.

## SQLite or PostgreSQL

**SQLite** is a file next to the server: nothing else to run, backups are one command. It allows **one server
process** and **one writer at a time** (writes queue; reads run in parallel). Good for:

- one machine, a few hundred writes per second at most, a database up to a few tens of GB;
- trying Autoxide, a single shop or site, an installation without an operations team.

**Move to PostgreSQL** ([how](DEPLOY.md#moving-from-sqlite-to-postgresql)) when any of these is true:

- you need **more than one server**: no downtime during updates, a second machine if the first fails, the API and
  the background work scaled separately;
- writes stay above a few hundred per second, or many people write at the same time and wait;
- you need point-in-time recovery or a read replica (`DATABASE_READ_URL`);
- the database grows past what a full copy for a backup handles comfortably (tens of GB).

## Tenants per server

In `multi` mode one process serves many tenants. Measured: 100 tenants on the shared database plus 10 tenants with
their own SQLite database, on one server — a tenant on its own database ran as fast as one on the shared database, with
no errors. What limits the number of tenants is their **traffic and data**, not the count:

- **Shared database** (the default): thousands of small tenants fit; every query is filtered by tenant and indexed
  on it.
- **Own database** (a placement) for large tenants, tenants that must be isolated, or to spread load over several
  database servers ([moving a tenant](DEPLOY.md#moving-a-tenant-to-another-database)). A server keeps
  `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` (default 32) of them open; each open one holds
  `AUTOXIDE_TENANCY_WRITE_CONNECTIONS` + `AUTOXIDE_TENANCY_READ_CONNECTIONS` connections (default 2 + 4).
- With many placements, give each group its own worker processes with `AUTOXIDE_WORKER_PLACEMENTS`.

## Suggested setups

| Size   | Servers                                                     | Database                                  | Files, mail              |
| ------ | ----------------------------------------------------------- | ----------------------------------------- | ------------------------ |
| Small  | 1 server, 1–2 vCPU, 1–2 GB RAM                              | SQLite on a local SSD                     | local disk, SMTP         |
| Medium | 2 servers (`AUTOXIDE_PROCESS_ROLE=all`) behind a proxy, 2–4 vCPU each | PostgreSQL, 2–4 vCPU, managed or with backups | S3, SMTP          |
| Large  | N servers with `api` + at least 2 with `worker`, 4+ vCPU each | PostgreSQL with a connection pooler, read replica | S3, SMTP          |

Connections: each server opens up to `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` + `AUTOXIDE_DATABASE_READ_CONNECTIONS`
(default 10 + 10) to the main database. Keep the sum over all servers below PostgreSQL's `max_connections` (default
100) minus what backups and administrators need, or put PgBouncer (session mode) in front. With several servers also
set the same `AUTOXIDE_AUTH_TOKEN_SECRET` everywhere and, to share rate limits per API key,
`AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` ([details](DEPLOY.md#running-several-servers)).

## What is tested with several servers

Every pull request runs, on SQLite and on PostgreSQL, a test where **three servers** — each with its own connection
pool, its own modules, its own job worker and its own event dispatcher, like three processes — start together on an
empty database and then work in parallel
([`crates/kernel/tests/integration/multi_server.rs`](../crates/kernel/tests/integration/multi_server.rs)):

- **Migrations** run once: the servers take the migration lock in turn; the total number of migrations they applied is
  exactly the number the program has, and none is left. The same holds for the real program with every module
  (`crates/app/src/e2e/startup.rs`: two `serve` started at once on an empty database).
- **Jobs** run once each; a job that fails is retried once, possibly on another server; a scheduled job produces one
  job per period however many servers see it come due.
- **Events** are delivered per subscriber: a healthy subscriber gets each event exactly once; a subscriber that fails
  the first time gets it exactly twice (the failure and one retry), whichever server retries; nothing ends in the
  dead-letter queue.
- **Losing the migration lock** (a proxy or failover cuts the connection that holds it on PostgreSQL) stops the
  migration run instead of letting a second server start one (`migration_lock.rs`).

SQLite passes the same test, but in production it still allows one server process: the file lock serialises writers,
and two machines cannot share a SQLite file over a network file system safely.

## Fault tests

Every pull request also breaks things on purpose, on SQLite and on PostgreSQL, and checks that the system recovers by
itself — no restart, no manual repair — without losing or doubling a finished job or event and without half-written
data ([`crates/kernel/tests/integration/faults.rs`](../crates/kernel/tests/integration/faults.rs),
[`crates/app/src/e2e/faults.rs`](../crates/app/src/e2e/faults.rs)):

| Fault | How it is caused | What is checked |
| ----- | ---------------- | --------------- |
| Connection lost in the middle of a transaction | PostgreSQL: `pg_terminate_backend` on the connection holding it; SQLite: the process dies before `COMMIT` | nothing of that transaction stays (no event without its job); the next request gets a fresh connection; later work runs once |
| Database restart or failover | PostgreSQL: every connection of the server is cut; SQLite: the process reopens the file | jobs and events waiting at that moment all run, each once; the server takes writes again without a restart |
| Disk full | PostgreSQL: **simulated** — a trigger the test adds makes inserts fail with the error code PostgreSQL returns when its disk is full (`53100 disk_full`); the CI machine's disk is not filled. SQLite: the file is capped (`max_page_count`, a real `SQLITE_FULL`) | every write is refused with an error (no crash, no hang) and leaves nothing behind; once space is freed, writes work again at once |
| Process killed while running a job or delivering an event | the server is stopped in the middle; its hold on the work expires | another server does the work again from the start; it **finishes exactly once**, nothing reaches the dead-letter queue |
| Process killed during migrations | the run is cancelled at several moments | the next run finishes; no migration is applied twice or skipped (a failing migration leaves nothing: `migration.rs`) |
| Process killed during a backup | `autoxide backup` cancelled before it starts, and the directory a cut just before its last step leaves (`backup.json` is written last, checked) | a cut directory has no `backup.json`, so `autoxide restore` refuses it; a finished one restores; the next backup works |

What this means for you:

- **At least once.** Work cut off in the middle is started again, so a job or an event subscriber can start twice
  for the same item; it finishes once. Module code must accept seeing the same event or job again
  ([`docs/MODULE_GUIDE.md`](MODULE_GUIDE.md)). Calls to outside providers carry idempotency keys for the same reason.
- A disk-full database refuses writes; free space (or grow the volume) and the server carries on without a restart.
  The alert rules in `deploy/prometheus` help to see it coming.
- During a PostgreSQL restart, a request that was using a cut connection can fail; retry it with the same
  `Idempotency-Key`. The test checks that later work succeeds, not what each interrupted request returns.
