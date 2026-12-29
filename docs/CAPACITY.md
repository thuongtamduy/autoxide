# Capacity and running several servers

Order of magnitude for planning, from [`BENCHMARKS.md`](BENCHMARKS.md) (release build, shared 4-core machine, database
on the same machine, PostgreSQL 16 untuned). Measure your own with `scripts/loadtest.sh` before going live.

## One server (4 cores, 64 connections)

| Work | SQLite | PostgreSQL |
| --- | --- | --- |
| Read with an access token (`GET /auth/me`) | ~4,500 req/s | ~4,000 req/s |
| Page of 50 rows (`GET /auth/users`) | ~1,750 req/s | ~3,000 req/s |
| Write with its event, same row | ~1,500 req/s | ~1,000 req/s |
| Write of new rows (`POST /files`, 4 KiB) | ~860 req/s | ~1,400 req/s |
| Log in (Argon2id, slow by design; use API keys for machines and agents) | ~150 req/s | ~150 req/s |

- Measured 02/12/2026 (official binary, jemalloc). Server CPU ≈ 0.5–0.8 ms per authenticated read, 1–1.5 ms per write.
- Idle: ~170 MB resident memory.
- Past saturation requests queue (latency grows) instead of failing; tested to 1,024 concurrent connections.

## SQLite or PostgreSQL

**SQLite:** one server process, one writer at a time (reads parallel). Fits one machine, at most a few hundred writes/s,
a database up to a few tens of GB.

**Move to PostgreSQL** ([how](DEPLOY.md#moving-from-sqlite-to-postgresql)) when you need any of:

- more than one server (updates without downtime, failover, API and workers scaled apart);
- sustained writes above a few hundred per second, or many concurrent writers waiting;
- point-in-time recovery or a read replica (`DATABASE_READ_URL`);
- a database too large for a full-copy backup (tens of GB).

## Tenants per server

Measured: 100 tenants on the shared database + 10 on their own SQLite database, one server, no errors, same speed. The
limit is tenants' traffic and data, not their count.

- **Shared database** (default): thousands of small tenants; every query filtered and indexed by tenant.
- **Own database** (placement) for large or isolated tenants, or to spread load: chosen when the tenant is created
  ([how](OPERATIONS.md#a-tenant-on-its-own-database)). A server keeps
  `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` (32) open, each with `AUTOXIDE_TENANCY_WRITE_CONNECTIONS` +
  `AUTOXIDE_TENANCY_READ_CONNECTIONS` (2 + 4) connections.
- Many placements: dedicated worker processes per group with `AUTOXIDE_WORKER_PLACEMENTS`. It splits background jobs and events
  only: a command (`doctor`, `keys`, `task`, `upgrade`…) covers every placement wherever it runs.

## Suggested setups

| Size | Servers | Database | Files, mail |
| --- | --- | --- | --- |
| Small | 1 server, 1–2 vCPU, 1–2 GB RAM | SQLite on local SSD | local disk, SMTP |
| Medium | 2 × `AUTOXIDE_PROCESS_ROLE=all` behind a proxy, 2–4 vCPU | PostgreSQL 2–4 vCPU, managed or backed up | S3, SMTP |
| Large | N × `api` + ≥ 2 × `worker`, 4+ vCPU | PostgreSQL + connection pooler + read replica | S3, SMTP |

Each server opens up to `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` + `AUTOXIDE_DATABASE_READ_CONNECTIONS` (10 + 10) to the
main database: keep the total under PostgreSQL's `max_connections` (100) minus room for backups and administrators, or
use PgBouncer in session mode. Several servers: [running several servers](OPERATIONS.md#running-several-servers).

## Tested with several servers

Every pull request, on SQLite and PostgreSQL: three servers (own pool, modules, job worker, event dispatcher) start
together on an empty database and work in parallel
([`multi_server.rs`](../crates/kernel/tests/integration/multi_server.rs); the real binary: two `serve` at once in
`crates/app/src/e2e/startup.rs`).

| Area | Guarantee checked |
| --- | --- |
| Migrations | Applied exactly once in total, none left (migration lock) |
| Jobs | Each runs once; a failure is retried once, maybe on another server; a scheduled job yields one job per period |
| Events | Healthy subscriber gets each event once; failing-once subscriber exactly twice; nothing dead-lettered |
| Lost migration lock (PostgreSQL connection cut) | The run stops instead of a second server starting one (`migration_lock.rs`) |

SQLite passes too, but production SQLite is still one process (no shared SQLite file over a network file system).

## Fault tests

Every pull request, both databases: the system recovers by itself, no lost or doubled finished work, no half-written
data ([`kernel faults.rs`](../crates/kernel/tests/integration/faults.rs), [`app faults.rs`](../crates/app/src/e2e/faults.rs)).

| Fault | How | Checked |
| --- | --- | --- |
| Connection lost mid-transaction | PostgreSQL `pg_terminate_backend`; SQLite process dies before `COMMIT` | Nothing of it stays; next request gets a fresh connection; later work runs once |
| Database restart / failover | PostgreSQL: all connections cut; SQLite: file reopened | Waiting jobs and events run once each; writes resume without restart |
| Disk full | PostgreSQL: **simulated** by a test trigger raising `53100 disk_full`; SQLite: real `SQLITE_FULL` via `max_page_count` | Writes refused with an error, nothing left behind; work again once space is freed |
| Process killed during a job / event delivery | Hold expires | Another server redoes it; finishes exactly once |
| Process killed during migrations | Cancelled at several points | Next run finishes; nothing applied twice or skipped |
| Process killed during a backup | Cancelled before start / before the last step | No `backup.json` (written last) → `restore` refuses; finished backups restore |

Consequences:

- **At least once:** a job or subscriber may start twice for one item; module code must tolerate it
  ([`MODULE_GUIDE.md`](MODULE_GUIDE.md)); provider calls carry idempotency keys.
- A request on a connection cut by a PostgreSQL restart can fail: retry with the same `Idempotency-Key`.
