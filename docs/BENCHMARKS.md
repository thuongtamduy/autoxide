# Benchmarks

All numbers: release build, **shared 4-vCPU cloud machine**, load generator and PostgreSQL 16 (untuned) on the same
machine. Use them to compare before / after a change on one machine, never across machines. Older numbers: git history
of this file.

## Tools

| Tool | Measures | Command |
| --- | --- | --- |
| Core benchmark | One in-process request through every kernel HTTP layer → handler → service → database (module `notes`) | `cargo bench -p autoxide-notes` (+ `TEST_DATABASE_URL=postgres://…`) |
| Load test | Real server: release binary, TCP, real sign-in (token, API key), workers running, `oha` | `scripts/loadtest.sh` · PostgreSQL: `LOADTEST_DATABASE_URL=postgres://…/empty_db` |
| SQL statements per request | Statements per hot path from `pg_stat_statements`; lists at 5 and 50 rows (N+1) | `LOADTEST_ONLY=queries` + `LOADTEST_DATABASE_URL` |
| Weekly CI load test | p95 of five hot paths vs `docs/quality/load-baseline.json` | `.github/workflows/load.yml` (`LOADTEST_ONLY=hot`) |
| Kernel micro benchmarks | Currency codes, permission checks, cursors, email checks, UUIDv7 (divan) | `cargo bench -p autoxide-kernel --bench hot_paths` |
| Event delivery, real server | Time for `audit` to record every event of 10 s of `PATCH /auth/users/{id}` | `LOADTEST_ONLY=events scripts/loadtest.sh` |
| Event dispatcher, job queue | Kernel delivery / job loop with no-op handlers (`#[ignore]`) | `cargo test --release -p autoxide-kernel --test integration do_toc_do_ -- --ignored --nocapture` |
| List full-text search | 50,000 rows, page of 20, median of 5 | `cargo test --release -p autoxide-kernel --test integration do_tim_toan_van_50k -- --ignored --nocapture` |

`scripts/loadtest.sh` needs `oha` (`cargo install oha --locked`), `curl`, `python3`; keyed writes go through
`scripts/load-write.py` (one `Idempotency-Key` per request). Other `LOADTEST_*` modes:

| Variable | Effect |
| --- | --- |
| `LOADTEST_ONLY=hot` | The CI set |
| `LOADTEST_ONLY=idempotency` | Same write with and without `Idempotency-Key` |
| `LOADTEST_ONLY=api_key` + `LOADTEST_RATE_LIMIT_STORE` | Rate limit store cost |
| `LOADTEST_ONLY=queries` | Needs `shared_preload_libraries = 'pg_stat_statements'`; restarts the server with `AUTOXIDE_PROCESS_ROLE=api` |
| `LOADTEST_SOAK=15m` | Mixed load; memory / open files / connections every 30 s, leak verdict |
| `LOADTEST_TENANCY=multi` | 100 shared + 10 dedicated tenants |
| `LOADTEST_DATASET=small\|full` | Realistic data from `scripts/bench-seed.sh` |
| `LOADTEST_BINARY=<path>` | Measure an existing binary |
| `LOADTEST_RAMP=64` | Connections |

**Comparing two versions:** run both binaries alternately, ≥ 2 rounds each, a new empty database each round (one round
drifts up to ~15%). **Run again** before / after changing a hot path (HTTP layers, authentication, `Find::page`, outbox,
job queue, idempotency, connection / transaction opening); > ~20% slower in p50 or throughput over several rounds: find
out why before committing.

## Current numbers (13/12/2026)

### Load test, 64 connections, 10 s

`develop` at `bee0ad3` plus the latest-delivery fix below. Mean of 2 rounds, empty database each round; round-to-round
spread ≤ 5% (most paths) and ≤ 12% on PostgreSQL writes and `GET /files/{id}/content`. Data: 120 users, 60 units, 60
webhook endpoints (subscribed to `*`, ~7 600 deliveries by the time the lists are read), 60 inbox notifications, their
audit log. CPU = server user + system time per request. SQLite is one file on the same disk; PostgreSQL 16 untuned.

| Path | SQLite req/s | p50 / p95 ms | CPU ms | PostgreSQL req/s | p50 / p95 ms | CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `GET /health/ready` | 19 174 | 3.4 / 5.0 | 0.15 | 24 332 | 2.5 / 5.1 | 0.09 |
| `GET /auth/me` (access token) | 4 838 | 13.3 / 18.2 | 0.75 | 4 368 | 14.5 / 18.8 | 0.48 |
| `GET /auth/me` (API key) | 4 364 | 14.6 / 18.9 | 0.82 | 3 908 | 16.1 / 20.9 | 0.54 |
| `GET /auth/users?limit=50` | 1 830 | 34.6 / 39.9 | 1.90 | 2 984 | 21.1 / 26.7 | 0.73 |
| `GET /audit?limit=50` | 2 099 | 30.2 / 35.2 | 1.71 | 3 413 | 18.6 / 23.7 | 0.71 |
| `GET /organizations/units?limit=50` | 2 767 | 22.9 / 27.1 | 1.28 | 4 156 | 15.2 / 20.0 | 0.55 |
| `GET /webhooks?limit=50` | 847 | 75.2 / 84.2 | 4.19 | 1 524 | 41.2 / 52.7 | 1.33 |
| `GET /notifications/me/inbox?limit=50` | 2 766 | 22.8 / 27.3 | 1.28 | 4 277 | 14.7 / 19.8 | 0.53 |
| GraphQL `auth_list_users(first: 50)` | 1 565 | 40.4 / 46.7 | 2.31 | 1 769 | 35.7 / 44.2 | 1.30 |
| `GET /files/{id}/content` (16 KiB) | 6 524 | 9.7 / 13.7 | 0.53 | 3 730 | 17.1 / 22.3 | 0.54 |
| MCP `tools/call auth.whoami` | 5 328 | 11.8 / 15.7 | 0.67 | 3 910 | 16.1 / 21.2 | 0.54 |
| `PATCH /auth/users/{id}` (write + event) | 1 308 | 48.4 / 55.4 | 1.39 | 1 120 | 53.6 / 81.5 | 1.15 |
| `POST /organizations/units` (key, write + event) | 642 | 98.9 / 123 | 1.79 | 778 | 80.0 / 101 | 1.18 |
| `POST /files/uploads` (4 KiB, key) | 1 514 | 42.5 / 48.5 | 0.95 | 2 380 | 25.7 / 44.6 | 0.57 |
| `POST /auth/login` (Argon2id, 16 conn.) | 137 | 121 / 157 | 26.9 | 103 | 164 / 197 | 25.0 |

Login: ~5% (SQLite) answered 429 by login throttling (one email hammered) — expected. No other failure, no `ERROR`
log line. Against 09/12 (a different load of the shared machine): no hot path slower by more than the spread, except
the SQLite inbox (4 996 → 2 766 req/s, 0.71 → 1.28 ms). **That is not a code regression:** the code of 11/12
(`23c437a8`, the commit that added the 09/12 table; `6493c494` is no longer in the history) built and run the same
day, the same way, on this machine gives the same inbox as today's (SQLite, SQLite, mean of 2 interleaved rounds):

| Build | `GET /notifications/me/inbox` req/s | `GET /webhooks` req/s | `POST /organizations/units` req/s |
| --- | ---: | ---: | ---: |
| `23c437a8` (11/12) | 3 140 | 850 | 659 |
| `bee0ad3` (`develop` before the fix) | 2 998 | 629 | 676 |
| `bee0ad3` + fix | 2 836 | 811 | 676 |

So the 09/12 inbox figure (4 996) is not reproducible here; why the machine or the data gave it then is unknown (the
script waited for a full inbox only from 12/12, which would make the old figure come from a smaller response, but that
is a guess, not measured).

**Why `GET /webhooks` was the slowest list.** The page shows each endpoint's latest delivery. The old query was
`MAX(created_at) … GROUP BY endpoint_id` over the endpoints of the page: the index read is covering but it still reads
*every* delivery of those endpoints, so the cost grew with the delivery history (7 600 rows ≈ 1.6 ms; a production
tenant has millions) — and the second query read full delivery rows. Now `Find::newest_per` (kernel) runs one `UNION
ALL` with `ORDER BY created_at DESC LIMIT 1` per endpoint (each branch selects only the delivery id, one index seek each) and
fetches those rows by primary key: the page costs 2
statements and its cost follows the page, not the history. Same machine, interleaved: 629 → 811 req/s (+29%; SQLite
CPU 5.5 → 4.6 ms; PostgreSQL ~1 140 → 1 524 req/s). `develop` had also become ~25% slower than `23c437a8` on this path;
the fix brings it back to about that level, and the remaining gap (~0.4 ms: it reads 7 600 deliveries seeded instead of
6 600, plus changes between the two commits) is not pinned down. The SQLite request is still ~4.5 ms against 1.3 ms for the units
list; that difference is not explained either (endpoint rows are wider, the response is 24 KB against 13 KB).

**Why `POST /organizations/units` is slower than other writes.** Not a bug. Idempotency key: −22% (SQLite) / −7%
(PostgreSQL) on `PATCH` (987 vs 1 263 / 1 027 vs 1 107 req/s). The rest is by design: a create takes the tenant-wide
exclusive tree lock (`OrgTree::lock`) for the whole write transaction (permission check, type check, tree insert,
unit insert, event), so concurrent creates in one tenant run one at a time: ~1.6 ms of exclusive time per create on both
databases, and the quota hold / confirm are two extra write transactions around it. Shortening the locked section would
touch the permission-versus-tree-move race the lock exists for, so it is left alone.

### SQL statements per request (PostgreSQL)

20 sequential requests per path; `BEGIN` / `COMMIT` not counted; "Log" = request-log row, written later in batches.
Lists run the same count at 5 and 50 rows: **no N+1**.

| Path | Statements | Log |
| --- | ---: | ---: |
| `POST /auth/login` | 15 | 0 |
| `POST /auth/refresh` | 5 | 0 |
| `GET /auth/me` (access token) | 3 | 1 |
| `GET /auth/me` (API key) | 4 | 1 |
| `GET /auth/users`, `/organizations/units` | 3 | 1 |
| `GET /webhooks` | 3 | 1 |
| `GET /notifications/me/inbox`, `/audit` | 2 | 1 |
| `POST /organizations/units` with `Idempotency-Key` | 16 | 1 |
| same key replayed | 3 | 1 |
| `PATCH /auth/users/{id}` (write + event) | 8 | 1 |
| MCP `tools/call` (`auth.whoami`, `auth.list_users` 50 rows) | 3 | 1 |
| GraphQL `auth_list_users` | 4 | 1 |

### Core benchmark (`cargo bench -p autoxide-notes`), 2 000 operations

| Operation | SQLite ops/s | p50 / p95 ms | PostgreSQL ops/s | p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| write (note + event) | 1 077 | 0.77 / 1.16 | 838 | 1.13 / 1.60 |
| read by id | 5 016 | 0.19 / 0.23 | 2 316 | 0.42 / 0.58 |
| list (page of 50) | 489 | 1.91 / 2.83 | 563 | 1.62 / 2.59 |
| concurrent write (16 tasks) | 1 035 | 14.0 / 21.6 | 1 939 | 7.8 / 11.9 |

SQLite has one writer, so concurrent writes queue; PostgreSQL writes concurrently ~2× faster (why many writers need
PostgreSQL, `docs/STACK.md`). The list was measured before the shareable-list fix below (~3× faster after).

### Background work

| What | SQLite | PostgreSQL |
| --- | ---: | ---: |
| Event dispatcher alone (2 no-op subscribers) | 4 925 events/s | 2 037 events/s |
| Job queue alone (no-op, 4 at a time) | 3 037 jobs/s | 1 946 jobs/s |
| Real server, events delivered after 10 s of `PATCH /auth/users` | ~380 events/s | ~390 events/s |
| Idle server | 2 statements/s | 2 statements/s, ~0.15% of one core |

During a write burst (1 225 events/s SQLite, 826 PostgreSQL) almost nothing is delivered; the backlog drains in
20–32 s afterwards. The cost is in subscribers, not the dispatcher (see known limit 2).

### List full-text search (`search::TextSearch`)

50,000 rows in one tenant. Baseline = same "has the words" condition without tiers.

| Query | SQLite `TextSearch` | SQLite baseline (scan) | Postgres `TextSearch` | Postgres baseline |
| --- | ---: | ---: | ---: | ---: |
| `xylanh` (1 match) | 1.1 ms | 12.9 ms | 0.36 ms | 0.16 ms |
| `user33333` (absent) | 1.4 ms | 12.5 ms | 1.7 ms | 0.86 ms |
| `zzzqqq` (no match) | 0.7 ms | 12.2 ms | 0.22 ms | 0.11 ms |
| `nguyen an` (common, 2 words) | 1.5 ms | 0.66 ms | 0.75 ms | 1.5 ms |
| `linh` (common, 1 word) | 0.51 ms | 0.24 ms | 0.14 ms | 0.14 ms |

- SQLite: rare / absent words ~10× faster (FTS5 instead of scanning the tenant); common words pay ~0.5 ms for the
  path-choosing sample and tiers, still < 2 ms.
- Postgres: planner picks GIN or the primary key on the short word-key column. Dropped: `(column || '')` (lost
  statistics, 8–15 ms) and AND-ing each word into the phrase tier (7 ms).

## Fixes of 09–10/12/2026 (before → after)

Old and new binary alternated on the same machine, new database each round; results unchanged (tests on both databases).

| Change | Measure | SQLite | PostgreSQL |
| --- | --- | ---: | ---: |
| `audit`: insert `ON CONFLICT DO NOTHING` instead of a lookup; "account deleted?" as `exists()` on new index `(tenant_id, subject, action)` | events/s, `LOADTEST_ONLY=events` | 282–310 → 501–554 | 212–224 → 233–242 |
| `webhooks`: index `(tenant_id, endpoint_id, created_at)` for each endpoint's latest delivery | `GET /webhooks?limit=50`: req/s · CPU ms | 341–411 → 609–743 · 9.5–8.0 → 4.8–5.6 | 1 423–1 501 → 1 591 · 1.03–1.09 → 1.07 (1 round) |
| `webhooks`: `Find::newest_per` branches select only the primary key; one outer fetch by primary key (SQL for 50 endpoints 65 KB → 13 KB) | `last_deliveries` for 50 endpoints, 2 000 deliveries, debug build, in-process, ms/call (not HTTP; req/s not re-measured) | 4.5 → 2.3 | 4.3 → 2.0 |
| Shareable list (`scope_on`): own records by index + shared by primary key, merged (`Cond::either`, `db/split.rs`) | notes list, ~2 000 notes: ops/s · p50 | 346–352 → 996–1 056 · 2.7 → 0.9 ms | 433–883 → 970–1 172 · 1.1–2.2 → 0.8–1.0 ms |
| `OrgTree::insert` locks root and reads parent in one statement | `POST /organizations/units` statements | — | 16.1 → 15.1 |
| `require_write_at_unlocked` after `OrgTree::lock` (no shared re-lock) | same, `modules/organizations/src/tests/statements.rs` | 11 → 10 | 11 → 10 |
| API key and its permissions in one `LEFT JOIN` | `GET /auth/me` (API key) statements, `modules/auth/src/me_statements_tests.rs` | 5 → 4 | 5 → 4 |
| `idempotency` group commit: a tenant's concurrent claims / saves share a transaction, ≤ 4 batches in flight (`modules/idempotency/src/batch.rs`) | `PATCH /auth/users/{id}` with key: req/s · CPU ms | 802–839 → 1 007–1 099 · 1.76–1.86 → 1.37–1.50 | 828–998 → 982–1 121 · 1.28–1.52 → 1.05–1.19 |
| (same) | `POST /organizations/units` (key) | 452–473 → 549–588 · 2.56–2.67 → 2.01–2.14 | 477–504 → 442–605 · 1.79–2.14 → 1.27–1.43 |

Plans checked with `EXPLAIN` on both databases: deletion lookup uses `audit_entry_subject_action_idx`; latest delivery
reads only `webhooks_delivery_endpoint_created_idx` (PostgreSQL index-only scan, 2.0 → 1.1 ms at 4 000 deliveries);
the shareable-notes page never reads every visible note (asserted on SQLite by `modules/notes/src/share_plan_tests.rs`).

## Known limits (by impact)

1. **`Idempotency-Key` costs ~¼ of write throughput on SQLite** (without key: 1 290–1 430 req/s): two extra
   statements (claim, save) on the single writer.
2. **Event delivery lags writes on PostgreSQL** (233–242 events/s vs 870–1 000 produced; SQLite 501–554 vs ~1 100).
   9.4 s of ~12 s database time during the drain is the dispatcher's one-event-at-a-time claim
   `UPDATE <module>_events SET claimed_until …` (1.2 ms).
3. **`GET /webhooks` reads index entries of every delivery of the page's endpoints** (30 days kept).
4. Minor: GraphQL +0.9 ms CPU vs REST on PostgreSQL (inner call authenticates again, by design); login runs 15
   statements, 6 for throttle counters (negligible next to Argon2id).

Checked and fine: no N+1; list queries indexed (small test tables may get sequential scans on PostgreSQL); idle polling
2 statements/s; dispatcher and job queue are not the bottleneck.

## Earlier findings still in force

| Date | Finding | Effect |
| --- | --- | --- |
| 11/11/2026 | `TCP_NODELAY` (Nagle + delayed ACK added ~40 ms) | file download 1 419 → 5 455 req/s |
| 11–16/11/2026 | One query for the caller's permissions | `GET /auth/me` 7 → 3 statements |
| 02/12/2026 | jemalloc in the `autoxide` binary (glibc allocator contends between tokio threads) | `auth/me` SQLite 2 175 → 4 519, PostgreSQL 1 983 → 3 698 req/s; idle RSS 246 → 171 MB with `background_threads` |
| 02/12/2026 | Ping a pooled connection only after 30 s idle | +23% on a PostgreSQL list |
| 02/12/2026 | `AUTOXIDE_REQUEST_LOG_READS=auto`: reads not logged on SQLite | `auth/me` 4 298 → 4 798 req/s |
| 12/11/2026 | 15 min soak, mixed load | no memory / file / connection leak, 100% success, both databases |
| 18/11/2026 | Rate limit store `database` vs `memory` | −1–11% req/s, up to +22% p95 on a bursting key; `memory` stays default |
| 19/11/2026 | Compression level 1 | JSON 4–5× smaller, no measurable cost; `openapi.json` (3 MB) 9–11 ms per request, behind `Cache-Control: max-age=300` |
| 20/11/2026 | Release profile `strip` + `lto = "thin"` + `codegen-units = 1` | binary 377 → 198 MB, 1–16% faster |
| 21/11/2026 | sccache for the CI test build | 37% faster warm; not used for clippy (slower) |
