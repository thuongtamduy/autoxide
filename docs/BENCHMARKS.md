# Benchmarks

**English** · [Tiếng Việt](BENCHMARKS.vi.md)

How fast the core is, how it is measured, and what the measurements found. Every number here comes from a release
build on a **shared 4-vCPU cloud machine** with the load generator on the same machine and PostgreSQL 16 (untuned) on
the same machine too. Absolute numbers depend on the machine: use them to compare **before and after** a change on the
same machine, never across machines. Older measurements live in the git history of this file.

## Tools

| Tool | Measures | Command |
| --- | --- | --- |
| Core benchmark | One request through every kernel HTTP layer → handler → service → database, in process, with the sample module `notes` | `cargo bench -p autoxide-notes` (add `TEST_DATABASE_URL=postgres://…` for PostgreSQL) |
| Load test | The real server: release binary, `autoxide serve`, real TCP, real sign-in (access token, API key), background workers running, `oha` as load generator | `scripts/loadtest.sh` (SQLite) · `LOADTEST_DATABASE_URL=postgres://…/empty_db scripts/loadtest.sh` |
| SQL statements per request | Statements each hot path runs, from `pg_stat_statements`, with lists at 5 and 50 rows to expose N+1 | `LOADTEST_ONLY=queries LOADTEST_DATABASE_URL=postgres://…/empty_db scripts/loadtest.sh` |
| Weekly CI load test | p95 of five hot paths compared with `docs/quality/load-baseline.json` | `.github/workflows/load.yml` (`LOADTEST_ONLY=hot`) |
| Kernel micro benchmarks | Currency codes, permission checks, cursors, email checks, UUIDv7 (divan) | `cargo bench -p autoxide-kernel --bench hot_paths` |
| Event delivery on the real server | Events produced by 10 s of `PATCH /auth/users/{id}` against the time until `audit` (which receives every event) has recorded them all | `LOADTEST_ONLY=events scripts/loadtest.sh` (add `LOADTEST_DATABASE_URL` for PostgreSQL) |
| Event dispatcher, job queue | The kernel's own delivery and job loop with handlers that do nothing (manual, `#[ignore]`) | `cargo test --release -p autoxide-kernel --test integration do_toc_do_ -- --ignored --nocapture` |

`scripts/loadtest.sh` needs `oha` (`cargo install oha --locked`), `curl` and `python3`. Write paths that need an
`Idempotency-Key` go through `scripts/load-write.py` (a different key per request, which `oha` cannot do). Other modes:
`LOADTEST_ONLY=hot` (the CI set), `LOADTEST_SOAK=15m` (mixed load, memory / open files / connections every 30 s, leak
verdict), `LOADTEST_TENANCY=multi` (100 shared + 10 dedicated tenants), `LOADTEST_ONLY=idempotency` (the same write
with and without `Idempotency-Key`), `LOADTEST_ONLY=api_key` with
`LOADTEST_RATE_LIMIT_STORE`, `LOADTEST_DATASET=small|full` (realistic data from `scripts/bench-seed.sh`),
`LOADTEST_BINARY=<path>` (measure an existing binary), `LOADTEST_ONLY=events` (event delivery rate). `LOADTEST_ONLY=queries` needs
`shared_preload_libraries = 'pg_stat_statements'` on the PostgreSQL server; it restarts the server with
`AUTOXIDE_PROCESS_ROLE=api` so background work does not mix into the counts.

**Comparing two versions:** build both, copy the old binary aside, then run the two binaries alternately (at least two
rounds each, a new empty database each round). One round on a shared machine drifts by up to ~15%.

**When to run again:** before and after any change to a hot path (kernel HTTP layers, authentication, `Find::page`,
outbox, job queue, idempotency, how connections or transactions open). Slower by more than ~20% in p50 or throughput
(over several rounds): find out why before committing.

## Current numbers — 09/12/2026

### Load test, 64 connections, 10 s each

`scripts/loadtest.sh` with `LOADTEST_RAMP=64`, `develop` at `6493c494`. Data: 120 users, 60 organization units, 60
webhook endpoints, 60 inbox notifications, the audit log they produced. CPU ms/req is server CPU time (user + system)
per request — less sensitive to the load generator than requests per second.

| Path | SQLite req/s | p50 / p95 ms | CPU ms/req | PostgreSQL req/s | p50 / p95 ms | CPU ms/req |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `GET /health/ready` | 22 345 | 2.9 / 3.6 | 0.11 | 22 292 | 2.8 / 3.9 | 0.11 |
| `GET /auth/me` (access token) | 5 255 | 12.0 / 17.1 | 0.68 | 3 117 | 20.8 / 27.4 | 0.73 |
| `GET /auth/me` (API key) | 4 478 | 13.9 / 18.7 | 0.79 | 2 325 | 27.0 / 35.3 | 0.96 |
| `GET /auth/users?limit=50` | 1 842 | 34.8 / 39.8 | 1.89 | 2 197 | 29.0 / 37.3 | 1.06 |
| `GET /audit?limit=50` | 2 066 | 30.7 / 36.2 | 1.72 | 2 546 | 24.6 / 33.3 | 0.99 |
| `GET /organizations/units?limit=50` | 2 750 | 23.0 / 27.2 | 1.29 | 2 538 | 24.8 / 32.7 | 0.93 |
| `GET /webhooks?limit=50` | **481** | 119 / 204 | **6.80** | **980** | 64.1 / 80.6 | 1.63 |
| `GET /notifications/me/inbox?limit=50` | 4 996 | 12.6 / 16.7 | 0.71 | 3 402 | 18.5 / 25.1 | 0.70 |
| GraphQL `auth_list_users(first: 50)` | 1 653 | 38.1 / 46.4 | 2.18 | 1 276 | 50.0 / 60.5 | 1.93 |
| `GET /files/{id}/content` (16 KiB) | 6 518 | 9.7 / 14.5 | 0.54 | 3 203 | 19.6 / 25.6 | 0.74 |
| MCP `tools/call auth.whoami` | 5 038 | 12.5 / 17.2 | 0.72 | 2 694 | 23.6 / 31.1 | 0.85 |
| `PATCH /auth/users/{id}` (write + event) | 1 430 | 43.4 / 59.7 | 1.34 | 1 086 | 54.2 / 88.9 | 1.22 |
| `POST /organizations/units` (`Idempotency-Key`, write + event) | **489** | 130 / 153 | 2.48 | **355** | 178 / 250 | 2.28 |
| `POST /files` (4 KiB, `Idempotency-Key`) | 787 | 74.3 / 105 | 2.00 | 1 122 | 53.6 / 80.3 | 1.51 |
| `POST /auth/login` (Argon2id, 16 connections) | 119 | 144 / 187 | 30.1 | 131 | 164 / 229 | 22.3 |

Sign-in is slow on purpose (Argon2id); with 16 connections hammering one email, login throttling answers part of the
requests with 429 (9% SQLite, 34% PostgreSQL) — the throttle working, not an error. No other request failed, the
server stayed ready and logged no `ERROR` line.

### SQL statements per request (PostgreSQL)

`LOADTEST_ONLY=queries`, 20 sequential requests per path; `BEGIN` / `COMMIT` not counted. "Log" is the request-log row,
written later in batches. Every list runs the same number of statements at 5 and at 50 rows: **no N+1**.

| Path | Statements | Log |
| --- | ---: | ---: |
| `POST /auth/login` | 15 | 0 |
| `POST /auth/refresh` | 5 | 0 |
| `GET /auth/me` (access token) | 3 | 1 |
| `GET /auth/me` (API key) | 4 (5 before 10/12/2026) | 1 |
| `GET /auth/users`, `/organizations/units` (5 or 50 rows) | 3 | 1 |
| `GET /webhooks` (5 or 50 rows) | 4 | 1 |
| `GET /notifications/me/inbox`, `/audit` (5 or 50 rows) | 2 | 1 |
| `POST /organizations/units` with `Idempotency-Key` | 16 | 1 |
| the same, sent again with the same key (replay) | 3 | 1 |
| `PATCH /auth/users/{id}` (write + event) | 8 | 1 |
| MCP `tools/call` (`auth.whoami`, `auth.list_users` 50 rows) | 3 | 1 |
| GraphQL `auth_list_users` (5 or 50 rows) | 4 | 1 |

### Core benchmark (`cargo bench -p autoxide-notes`), 2 000 operations each

| Operation | SQLite ops/s | p50 / p95 ms | PostgreSQL ops/s | p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| write (create note + event) | 1 077 | 0.77 / 1.16 | 838 | 1.13 / 1.60 |
| read (note by id) | 5 016 | 0.19 / 0.23 | 2 316 | 0.42 / 0.58 |
| list (page of 50) | 489 | 1.91 / 2.83 | 563 | 1.62 / 2.59 |
| concurrent write (16 tasks) | 1 035 | 14.0 / 21.6 | 1 939 | 7.8 / 11.9 |

SQLite has one writer, so concurrent writes queue (throughput does not grow with tasks); PostgreSQL writes concurrently
about twice as fast — the reason a production server with many writers should use PostgreSQL (`docs/STACK.md`). The list
is slower than in earlier measurements because of record sharing; it is about three times faster after the fix (see
"Fixes of 09/12/2026").

### Background work

| What | SQLite | PostgreSQL |
| --- | ---: | ---: |
| Event dispatcher alone (two subscribers that do nothing) | 4 925 events/s | 2 037 events/s |
| Job queue alone (handler does nothing, 4 at a time) | 3 037 jobs/s | 1 946 jobs/s |
| Real server: events delivered after 10 s of `PATCH /auth/users` | ~380 events/s | ~390 events/s |
| Idle server: statements per second, CPU | 2 per s | 2 per s, ~0.15% of one core |

During a 10 s write burst (1 225 events/s on SQLite, 826 on PostgreSQL) almost no event is delivered; the backlog
drains afterwards in 20–32 s. The kernel dispatcher alone is 5–12 times faster than that: the time goes to the
subscribers — the `audit` one, fixed in "Fixes of 09/12/2026"; what remains is in "Open findings".

## Fixes of 09/12/2026 — before / after

Open findings 2–5 below, fixed on branch `claude/sua-cho-cham` and measured with the tools above: the two release binaries
(`develop` at `3e5c3764` and the fix) run alternately, a new empty database each round, same machine. Results of every
list and query are unchanged (tests on both databases).

| What changed | Measure | SQLite before → after | PostgreSQL before → after |
| --- | --- | ---: | ---: |
| `audit` writes an event with one statement fewer (insert `ON CONFLICT DO NOTHING` instead of an "already recorded?" query); the "account deleted?" lookup is `SELECT 1 … LIMIT 1` (`db` `exists()`) through a new index `(tenant_id, subject, action)` | events delivered per second, `LOADTEST_ONLY=events`, 2 rounds | 282–310 → **501–554** | 212–224 → 233–242 |
| `webhooks`: index `(tenant_id, endpoint_id, created_at)` for each endpoint's latest delivery | `GET /webhooks?limit=50`, 64 connections: req/s · CPU ms/req | 341–411 → **609–743** · 9.5–8.0 → 4.8–5.6 | 1 423–1 501 → 1 591 · 1.03–1.09 → 1.07 |
| A page of a shareable list (`scope_on`) runs "own records" through its index and "shared with me" from the list of shares through the primary key, then merges (`Cond::either`, `db/split.rs`) | `cargo bench -p autoxide-notes`, list (page of 50, ~2 000 notes), 2 rounds: ops/s · p50 | 346–352 → **996–1 056** · 2.7 → 0.9 ms | 433–883 → **970–1 172** · 1.1–2.2 → 0.8–1.0 ms |
| `OrgTree::insert` locks the root and reads the parent in one statement | `POST /organizations/units`: statements (`LOADTEST_ONLY=queries`) | — | 16.1 → 15.1 (`kernel_org_units` read 5 → 4 times) |
| (10/12/2026) After `OrgTree::lock` the module checks the target with `require_write_at_unlocked`: every command that changes the tree or a writable flag locks the root first, so it already waits for this transaction; the shared re-lock of the root added a statement and nothing else | `POST /organizations/units` (tenant-wide admin): statements, `modules/organizations/src/tests/statements.rs` | 11 → **10** (`kernel_org_units` read 4 → 3 times) | 11 → **10** |
| (10/12/2026) An API key and its permissions are read in one statement (`LEFT JOIN`) | `GET /auth/me` with an API key: statements, `modules/auth/src/me_statements_tests.rs` | 5 → **4** (access token: 3) | 5 → **4** |

The PostgreSQL `GET /webhooks` "after" has one round only: the machine restarted during the second, and the machine it
came back on was about half as fast, so that round is not comparable. Other paths of the load test (`GET /audit`,
`GET /organizations/units`, `PATCH /auth/users`, `POST /organizations/units`) stayed within round-to-round noise. Query
plans checked with `EXPLAIN` on both databases: the deletion lookup uses `audit_entry_subject_action_idx`, the latest-delivery
query reads only `webhooks_delivery_endpoint_created_idx` (PostgreSQL: index-only scan instead of a sequential scan, 2.0 →
1.1 ms at 4 000 deliveries), the shareable-notes page has no step that reads every visible note (asserted by
`modules/notes/src/share_plan_tests.rs` on SQLite).

## Open findings

Measured on 09/12/2026, ordered by impact. Each one names where the fix belongs.

1. **`Idempotency-Key` still costs about a quarter of write throughput on SQLite** (was nearly half). Each keyed
   command claims its key and saves its result in write transactions of their own. Since 09/12/2026 the `idempotency`
   store batches these writes: concurrent requests of a tenant share one transaction, with up to 4 batches in flight
   (group commit, `modules/idempotency/src/batch.rs`). `LOADTEST_ONLY=idempotency`, 64 connections, old and new binary
   run alternately on the same machine:

   | Path | Before (req/s, CPU ms/req) | After (req/s, CPU ms/req) |
   | --- | ---: | ---: |
   | SQLite `PATCH /auth/users/{id}` without key | 1 290–1 430, 1.27–1.40 | (same) |
   | SQLite `PATCH /auth/users/{id}` with key | 802–839, 1.76–1.86 | 1 007–1 099, 1.37–1.50 |
   | SQLite `POST /organizations/units` (key) | 452–473, 2.56–2.67 | 549–588, 2.01–2.14 |
   | PostgreSQL `PATCH /auth/users/{id}` without key | 1 120–1 210, 1.03–1.11 | (same) |
   | PostgreSQL `PATCH /auth/users/{id}` with key | 828–998, 1.28–1.52 | 982–1 121, 1.05–1.19 |
   | PostgreSQL `POST /organizations/units` (key) | 477–504, 1.79–2.14 | 442–605, 1.27–1.43 |

   PostgreSQL throughput is noisy on this shared machine; its server CPU per keyed request fell by about a quarter.
   The statements per request are the same; only `BEGIN` / `COMMIT` pairs are shared. What remains: two extra
   statements (claim, save) on the single SQLite writer. Further fix direction: let the store write the result in the
   command's own transaction (needs a hook in the kernel's write handle).
2. **Event delivery still lags behind writes on PostgreSQL** (233–242 events/s against 870–1 000 produced; SQLite
   501–554 against ~1 100). The `audit` subscriber is no longer the cost (fixed above: per event it locks the chain head,
   looks up an account deletion only for account events, inserts, moves the head — each under 0.1 ms on PostgreSQL). During
   the drain, 9.4 s of ~12 s of database time went to the kernel dispatcher's claim
   `UPDATE <module>_events SET claimed_until … WHERE id = …` (1.2 ms mean, one event at a time). Fix direction (kernel event
   dispatcher): claim a batch of events per subscriber in one statement; then batching in the subscriber.
3. **`GET /webhooks` still reads the index entries of every delivery of the page's endpoints** (fixed above for the rows
   themselves: an index-only scan, no delivery body read). The cost still grows with delivery history, which is kept 30
   days. Fix direction if it matters: one "latest" lookup per endpoint (`MAX(created_at)` per endpoint is an index seek on
   both databases) or a `last_delivery_id` kept on the endpoint.
4. **Smaller:** GraphQL costs ~0.9 ms more CPU than the
   same REST list on PostgreSQL (the inner call authenticates again, by design); sign-in runs 15 statements, six of them for
   the two throttle counters — negligible next to Argon2id.

Checked and fine: no N+1 on any list; list queries use an index (tables in the test data are small, so PostgreSQL
sometimes prefers a sequential scan — only `webhooks_delivery` is large, see finding 3); idle server polls 2
statements per second; the kernel dispatcher and job queue are not the bottleneck.

## Earlier findings still in force

- **`TCP_NODELAY`** (11/11/2026): without it a response split in two segments waited ~40 ms on Nagle + delayed ACK; file
  download 1 419 → 5 455 req/s.
- **One query for the caller's permissions** (11/11, 16/11/2026): `GET /auth/me` went from 7 to 3 statements.
- **jemalloc** in the `autoxide` binary (02/12/2026): `auth/me` 2 175 → 4 519 req/s on SQLite, 1 983 → 3 698 on
  PostgreSQL; glibc's allocator contends between tokio threads. With `background_threads`, idle RSS 246 → 171 MB.
- **Ping a pooled connection only after 30 s idle** (02/12/2026): +23% on a PostgreSQL list.
- **Request log sampling** (`AUTOXIDE_REQUEST_LOG_READS=auto`, 02/12/2026): reads are not logged on SQLite, where every
  row waits for the one writer — `auth/me` 4 298 → 4 798 req/s.
- **Soak** (12/11/2026, 15 min mixed load): no memory, file or connection leak on either database, 100% success.
- **Rate limit store** (18/11/2026): `memory` costs nothing measurable; `database` costs 1–11% req/s and up to +22%
  p95 when one key bursts, so `memory` stays the default.
- **Response compression** (19/11/2026): level 1 shrinks JSON 4–5 times with no measurable cost; `openapi.json` (3 MB)
  is compressed per request (9–11 ms), acceptable behind `Cache-Control: max-age=300`.
- **Release profile** (20/11/2026): `strip` + `lto = "thin"` + `codegen-units = 1`: binary 377 → 198 MB, 1–16% faster
  than the default profile.
- **sccache** for the CI test build (21/11/2026): 37% faster on a warm cache; slower for clippy, so not used there.

## Full-text search in lists (`search::TextSearch`) — 09/12/2026

Measured with `crates/kernel/tests/integration/text_search.rs::do_tim_toan_van_50k` (`cargo test --release -p
autoxide-kernel --test integration do_tim_toan_van_50k -- --ignored --nocapture`, add `TEST_DATABASE_URL` for
Postgres): 50,000 rows in one tenant, page of 20, median of 5 runs, release build, 4 vCPU cloud machine, PostgreSQL 16
on the same machine. "Baseline" is the same "has the words" condition without tiers.

| Query | SQLite `TextSearch` | SQLite baseline (scan) | Postgres `TextSearch` | Postgres baseline |
| --- | ---: | ---: | ---: | ---: |
| `xylanh` (1 match) | 1.1 ms | 12.9 ms | 0.36 ms | 0.16 ms |
| `user33333` (absent) | 1.4 ms | 12.5 ms | 1.7 ms | 0.86 ms |
| `zzzqqq` (no match) | 0.7 ms | 12.2 ms | 0.22 ms | 0.11 ms |
| `nguyen an` (common, 2 words) | 1.5 ms | 0.66 ms | 0.75 ms | 1.5 ms |
| `linh` (common, 1 word) | 0.51 ms | 0.24 ms | 0.14 ms | 0.14 ms |

- SQLite: rare or absent words are ~10× faster (FTS5 table instead of scanning the tenant); common words pay ~0.5 ms
  for the sampling query that picks the path and for the tiers, still under 2 ms.
- Postgres: the planner chooses between the GIN index and the primary key on the short word-key column. Two
  formulations were dropped because they broke estimates: the kernel's `(column || '')` trick (lost column statistics,
  8–15 ms) and AND-ing each word into the phrase tier (7 ms).
