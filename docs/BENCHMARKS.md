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
| Weekly CI load test | p95 of every module's hot paths on the `large` dataset at 10% vs `docs/quality/load-baseline.json` | `.github/workflows/load.yml` (`LOADTEST_ONLY=modules`) |
| Large dataset | Millions of rows in every module's big tables, several tenants | `scripts/bench-seed.sh large` (see [Datasets](#datasets)) |
| Query plans of the main lists | `EXPLAIN` on PostgreSQL, the same statements on SQLite; flags a full scan of the list's table | `LOADTEST_ONLY=plans` + `LOADTEST_DATASET`, then `scripts/load-plans.py sqlite <file> <statements.json>` |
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
| `LOADTEST_TENANCY=multi` | 100 tenants |
| `LOADTEST_DATASET=small\|full\|large` | Realistic data from `scripts/bench-seed.sh` (`large` runs multi-tenant, with neighbour tenants) |
| `LOADTEST_ONLY=modules` | Hot paths of every module (needs `LOADTEST_DATASET`) |
| `LOADTEST_SEEDED=<dir>` | Measure again on a database seeded before (its work directory; same `LOADTEST_DATABASE_URL` and `AUTOXIDE_SECRET_KEY`) |
| `LOADTEST_BINARY=<path>` | Measure an existing binary |
| `LOADTEST_RAMP=64` | Connections |

**Comparing two versions:** run both binaries alternately, ≥ 2 rounds each, a new empty database each round (one round
drifts up to ~15%). **Run again** before / after changing a hot path (HTTP layers, authentication, `Find::page`, outbox,
job queue, idempotency, connection / transaction opening); > ~20% slower in p50 or throughput over several rounds: find
out why before committing.

## Datasets

`scripts/bench-seed.sh <size>` runs `autoxide task <module>.bench_seed` (binary built with `--features bench-seed`) for
every module, each writing its own tables in batches (1 000 rows per transaction), the same way on both databases. Rows
of the tenant measured (`default`) at size `large`; `full` is 1/10–1/20 of it, `small` ~1/1000. `BENCH_SCALE=<percent>`
scales every count. `large` also makes 3 neighbour tenants (`BENCH_NEIGHBOURS`) with ¼ of the rows each, so every list
must filter by tenant in shared tables.

| Module | Rows (`large`, tenant measured) |
| --- | --- |
| `auth` | 100 000 users, 100 000 role memberships |
| `organizations` | 10 000 units (4 levels), 1 000 groups, 100 000 group members |
| `audit` | 2 000 000 entries on a valid hash chain |
| `notifications` | 1 000 000 inbox items (20 000 for the administrator) |
| `webhooks` | 200 endpoints (disabled: no live sending), 1 000 000 deliveries, ~741 000 attempts |
| `idempotency` | 1 000 000 stored keys (expire 23–24 h after seeding: measure within that) |
| `files` | 500 000 files (metadata only: content downloads fail), ~5 000 share links |
| `mail` | 1 000 000 log rows, 10 000 bounce records |
| `privacy` | 1 000 000 consent records, 50 000 subject requests, 100 breaches |
| `address` | 30 lists of administrative units (~100 000 units, shared by all tenants) |
| `notes` (sample module, not in the binary) | `BENCH_NOTES_ROWS=<n> cargo bench -p autoxide-notes` seeds `n` notes first |

Seeding `large` (with neighbours, ~15 million rows), 4-vCPU cloud machine, commit `cc465c7`:

| | Time | Database size | Slowest module (tenant measured) |
| --- | ---: | ---: | --- |
| SQLite | 2 207 s | 11 GB | webhooks 334 s, audit 301 s |
| PostgreSQL 16 | 759 s | 12 GB | audit 116 s, webhooks 111 s |
| CI runner, `BENCH_SCALE=10` (runs 49220659719, 49224381071) | SQLite 201 / 172 s · PostgreSQL 80 / 74 s | | |

Whole CI job (`load.yml`, per database): ~22 min — build 9–15 min, seed 1–3 min, 47 paths × 10 s ≈ 8 min. The baseline
(`docs/quality/load-baseline.json`) is the worse p95 of those two runs.

## `GET /webhooks` (30/12/2026)

`GET /webhooks?limit=50`, 64 connections, 10 s, the data of `scripts/loadtest.sh` (60 endpoints, ~5 500 deliveries),
old and new release binary alternated, new database each round, same 4-vCPU machine. 3 rounds on SQLite, 2 on
PostgreSQL 19; `units` is the unchanged control.

| | SQLite req/s | CPU ms | PostgreSQL req/s | CPU ms |
| --- | ---: | ---: | ---: | ---: |
| `webhooks` before → after | 394–408 → 743–760 | 8.7–8.9 → 4.8 | 626–638 → 694–756 | 2.6 → 2.2–2.4 |
| `units` in the same rounds | 1 822–1 850 → 1 928–1 966 | 2.0 → 1.9 | 2 170–2 441 → 2 230–2 675 | 1.0–1.1 → 0.9–1.0 |

**Cause** (CPU profile): the index of the latest delivery, `(tenant_id, endpoint_id, created_at)`, lacked the
tie-breaker `id` of the query.

- SQLite built a temporary B-tree for each of the 50 branches. Creating and freeing them takes a process-wide lock,
  so concurrent requests queued on it. A trial index ending in `id`, with no code change: 618 → 921 req/s, CPU
  5.9 → 4.0 ms.
- PostgreSQL sorted the ties too, and could walk the `created_at` index of the clean-up instead. Measured with `psql`
  on 500 000 deliveries, generic plan of the prepared statement: a branch for an endpoint with only old deliveries, or
  none, read the **whole table**. With the new index all branches are index-only scans, in the generic and in the
  custom plan.

**Fix:** migration `m0006_latest_delivery_index` (the index gains `id`), and the query reads only the columns
`last_delivery` shows, not the request body or the response. On 500 000 deliveries the migration takes 1.3 s on
SQLite and 0.5 s on PostgreSQL; writes to the table wait meanwhile.

Reading fewer columns, on its own (old and new query, both on the new index, SQLite, same seeded database, 2 alternated
rounds): 841–902 → 972–1 087 req/s with request bodies of ~450 bytes, 740–748 → 1 008–1 014 req/s with bodies of 8 KB.

**Still slower than `units`,** not changed here:

- The page reads two sets of rows (endpoints and their latest deliveries).
- SQLite: every value of every row is copied out of the library under the lock of its memory statistics. This is so
  for every list; the longer the page and the wider the row, the more it costs.
- PostgreSQL plans the 50 sub-selects again whenever it uses a custom plan (~4 ms planning, measured with `psql`).

## Large dataset (14/12/2026)

`LOADTEST_ONLY=modules` on the `large` dataset above (after `ANALYZE` on PostgreSQL), 64 connections, 10 s per path,
1 round each, commit `cc465c7`, same 4-vCPU machine as below. Compare with the empty-database table below for the
paths both have.

| Path | SQLite req/s | p50 / p95 ms | CPU ms | PostgreSQL req/s | p50 / p95 ms | CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| login | 10 | 783 / 951 | 402.89 | 20 | 37.6 / 71.5 | 79.45 |
| read (auth/me) | 430 | 147 / 180 | 9.02 | 2 276 | 27.4 / 35.8 | 0.95 |
| list (page of 50) | 1 172 | 54.2 / 63.3 | 2.97 | 1 588 | 40.0 / 49.0 | 1.39 |
| auth: users next page | 1 219 | 52.5 / 59.1 | 2.89 | 1 769 | 35.8 / 44.5 | 1.33 |
| auth: users search=garden | not measured | | | 1 048 | 60.7 / 73.8 | 1.59 |
| auth: user by id | 4 329 | 14.4 / 21.5 | 0.81 | 3 023 | 20.9 / 27.1 | 0.78 |
| start upload (4 KiB) | 1 167 | 53.3 / 71.4 | 1.96 | 1 944 | 31.0 / 56.9 | 1.03 |
| mcp tools/call | 195 | 320 / 416 | 19.79 | 2 411 | 26.3 / 32.6 | 0.96 |
| mcp: auth.list_users (50) | 780 | 82.2 / 91.3 | 4.63 | 1 473 | 43.0 / 52.7 | 1.63 |
| auth: PATCH user (write + event) | 631 | 98.0 / 139 | 4.17 | 394 | 157 / 247 | 3.99 |
| organizations: units | 1 453 | 43.9 / 51.5 | 2.45 | 2 343 | 26.9 / 35.1 | 1.02 |
| organizations: units next page | 1 393 | 45.6 / 54.5 | 2.52 | 2 337 | 27.1 / 34.3 | 1.04 |
| organizations: units of a region | 3 163 | 20.1 / 25.5 | 1.12 | 3 138 | 20.2 / 26.3 | 0.77 |
| organizations: units type=store | 1 489 | 42.7 / 50.3 | 2.38 | 2 406 | 26.2 / 33.7 | 1.02 |
| organizations: group members | 2 352 | 27.1 / 32.8 | 1.51 | 2 775 | 22.8 / 29.4 | 0.88 |
| organizations: create unit (key) | 496 | 126 / 146 | 4.44 | 415 | 144 / 229 | 3.79 |
| audit: entries | 1 442 | 44.2 / 51.4 | 2.47 | 2 107 | 30.1 / 38.3 | 1.18 |
| audit: entries next page | 1 429 | 44.5 / 52.1 | 2.47 | 2 081 | 30.4 / 38.0 | 1.18 |
| audit: action filter | 1 211 | 52.5 / 61.7 | 2.93 | 2 075 | 30.3 / 38.9 | 1.20 |
| audit: actor = admin | 1 439 | 44.2 / 52.4 | 2.47 | 2 336 | 27.1 / 34.7 | 1.12 |
| audit: entry by id | 3 755 | 17.1 / 23.9 | 0.92 | 3 509 | 18.0 / 23.6 | 0.68 |
| mcp: audit.list_entries (50) | 1 142 | 56.0 / 64.5 | 3.15 | 1 733 | 36.4 / 46.0 | 1.57 |
| notifications: inbox | 1 170 | 54.1 / 66.3 | 3.05 | 2 340 | 27.0 / 34.2 | 1.10 |
| notifications: inbox unread | 963 | 65.1 / 85.5 | 3.66 | 2 269 | 27.9 / 35.3 | 1.12 |
| notifications: inbox next page | 1 172 | 54.5 / 66.1 | 3.03 | 2 302 | 27.5 / 34.8 | 1.11 |
| notifications: unread count | 65 | 1064 / 1362 | 66.26 | 428 | 151 / 174 | 1.44 |
| webhooks: endpoints | 243 | 264 / 313 | 14.95 | 446 | 142 / 173 | 3.57 |
| webhooks: deliveries of endpoint | 861 | 73.8 / 92.9 | 4.15 | 1 923 | 33.0 / 40.2 | 1.24 |
| webhooks: deliveries next page | 863 | 73.3 / 93.0 | 4.12 | 2 085 | 30.5 / 37.7 | 1.19 |
| webhooks: all deliveries | 672 | 95.9 / 114 | 5.20 | 1 596 | 39.8 / 48.1 | 1.37 |
| webhooks: failed deliveries | 672 | 96.0 / 113 | 5.25 | 1 639 | 38.9 / 46.5 | 1.35 |
| files: list | 1 475 | 43.2 / 50.5 | 2.43 | 2 278 | 27.8 / 34.7 | 1.10 |
| files: list next page | 1 511 | 42.2 / 50.0 | 2.35 | 2 210 | 28.6 / 36.2 | 1.11 |
| files: content_type=image/ | 1 378 | 46.4 / 53.6 | 2.62 | 2 249 | 28.1 / 35.2 | 1.09 |
| files: file by id | 3 814 | 17.0 / 23.2 | 0.93 | 3 772 | 16.8 / 22.0 | 0.64 |
| mail: messages | 1 082 | 58.5 / 74.3 | 3.27 | 2 547 | 24.9 / 31.5 | 0.95 |
| mail: messages next page | 1 044 | 60.8 / 75.6 | 3.44 | 2 495 | 25.4 / 32.3 | 0.97 |
| mail: messages status=bounced | 1 080 | 58.9 / 73.6 | 3.34 | 2 469 | 25.7 / 32.4 | 0.98 |
| mail: bounces | 1 176 | 54.3 / 65.3 | 3.03 | 2 385 | 26.4 / 34.0 | 1.05 |
| privacy: requests | 881 | 72.2 / 86.3 | 4.08 | 2 086 | 30.3 / 38.4 | 1.25 |
| privacy: requests status=completed | 836 | 76.6 / 90.5 | 4.30 | 2 035 | 31.0 / 39.9 | 1.28 |
| privacy: request by id | 3 715 | 17.2 / 24.3 | 0.94 | 3 584 | 17.6 / 23.5 | 0.66 |
| privacy: consent history of a user | 1 400 | 45.7 / 55.4 | 2.57 | 2 735 | 23.2 / 29.5 | 0.92 |
| privacy: consents of a user | 81 | 842 / 935 | 51.20 | 1 033 | 61.8 / 73.2 | 2.02 |
| address: communes of a province | 684 | 92.5 / 113 | 5.28 | 1 473 | 43.3 / 51.8 | 1.23 |
| address: search units | 25 | 3227 / 3480 | 208.62 | 103 | 676 / 769 | 3.57 |

Statements per request were counted with `pg_stat_statements` for each slow path (10 sequential requests); query plans
of 24 main lists (`LOADTEST_ONLY=plans`): **no list reads its whole table** on either database (every plan is an index
range or lookup; two statements could not be replayed on SQLite: the `webhooks` latest-delivery `UNION ALL` and the
`address` search with an escaped `LIKE`). Lists, page 2 and reads by id cost about the same as on an empty database
(PostgreSQL 0.6–1.4 ms CPU, SQLite 0.8–3.3 ms).

### Slow paths found

| Path | Measured | Cause | Status |
| --- | --- | --- | --- |
| SQLite `GET /auth/me`, MCP `auth.whoami`, `POST /auth/login` | 430 req/s, 9.0 ms CPU (empty database: 4 838, 0.75 ms); login 403 ms CPU | The "role requires MFA" column of the caller's row is `id IN (SELECT user_id FROM auth_user_role WHERE tenant_id = ? AND role_id IN (…))`: SQLite builds the list of **every** membership of the tenant (100 000) on each request — 8.3 ms; the same check as a correlated `EXISTS` on the caller takes 0.39 ms. PostgreSQL is not affected (2 276 req/s, 0.95 ms) | **Fixed in 1257ba6** (the sub-select also filters on the caller): that statement alone, 100 000 users and memberships — SQLite 10.1–11.9 → 0.007–0.010 ms, PostgreSQL 2.94 → 0.018 ms (statement time, not a load test; req/s not measured again) |
| `GET /notifications/me/inbox/unread-count` | SQLite 65 req/s (66 ms CPU); PostgreSQL 428 req/s, 3.0 ms per count | Index `(tenant_id, user_id, read_at)`, then `done` checked row by row over every unread item (~6 000 for the administrator) | Fixed in d72538f: index `(tenant_id, user_id, read_at, done, id)` (migration `m0005_unread_count_index`). The query alone (not HTTP req/s), 1 M inbox rows, a recipient with 5 946 unread: SQLite 11.4 → 0.17 ms per count (covering index); PostgreSQL 0.99 → 0.54 ms (index-only scan) |
| `GET /address/units?q=ha noi` | SQLite 25 req/s (209 ms CPU); PostgreSQL 103 req/s, 13.9 ms per query | `name_folded LIKE '%…%'` cannot use an index: the page walks `(country, code, id)` through every unit of all 30 lists (current and history) to find a rare name. One real list (3 355 units) is ~30× smaller | Left: a text index (`search::TextSearch`) would page by id instead of code (an API change) |
| `GET /webhooks?limit=50` | SQLite 243 req/s (15 ms CPU); PostgreSQL 446 req/s, 1.0 ms per page | Latest delivery of the 50 endpoints (`Find::newest_per`, 50 index seeks in one `UNION ALL`): cheap in the database, the cost is building / decoding 50 sub-selects | Fixed in 3f363f4: `Find::newest_per` selects only the primary key in each branch, then reads the rows in one outer query. In process (not HTTP req/s), debug build, 50 endpoints: SQLite 4.5 → 2.3 ms per call; PostgreSQL 4.3 → 2.0 ms |
| `GET /privacy/users/{id}/consents` | SQLite 81 req/s (51 ms CPU); PostgreSQL 1 033 req/s, 18 ms per query | The administrator has 1 000 subject requests in the seed (2% of all): the restriction lookup filters `kind` / `status` row by row after `(tenant_id, user_id, id)`. A real person has a handful | Seed artefact; not changed |
| PostgreSQL `GET /files?content_type=image/` at `BENCH_SCALE=10` on the CI runner | 165–192 req/s, p95 394–465 ms (other file lists ~2 000 req/s, p95 ~35 ms); at full size on the cloud machine 2 249 req/s | Not found: same with and without `ANALYZE` after seeding; not reproduced at full size | Open |
| Writes with an event (`PATCH /auth/users/{id}`, `POST /organizations/units`) | PostgreSQL 394 / 415 req/s (empty: 1 120 / 778) | The scheduled backup (`AUTOXIDE_BACKUP_INTERVAL_HOURS`, default 24) runs at the first start, when no backup exists yet, and copies every table during the burst. `PATCH` at `BENCH_SCALE=10`, 64 connections, 10 s, 3 rounds on the cloud machine: PostgreSQL backup on 424–553 req/s (3.0–4.0 ms CPU) vs off 645–875 (1.5–2.0 ms); SQLite on ~825 (3.2 ms) vs off ~1 090 (1.8 ms). The webhook fan-out is not the cause: removing all 200 seeded endpoints changes nothing measurable on PostgreSQL and ~5% on SQLite. The same-row `PATCH` also waits on the row lock (`SELECT … FOR UPDATE` 12–18 ms mean) | `scripts/loadtest.sh` turns scheduled backups off. Fan-out reads only endpoints on or turned off within `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` (SQLite 1 033 → 1 085 req/s, PostgreSQL unchanged within noise). A lighter first backup is in progress on branch `claude/backup-dau-nhe` |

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
list; explained on 30/12 ([`GET /webhooks`](#get-webhooks-30122026)).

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

Text in a child table (30/12/2026): 50,000 records with 3 texts each in one tenant, the records whose text matches, sorted
by price, page of 20, `exists_in`; best of 7, debug build, in-process. Before → after `TextSearch::matches` in a subquery
goes through the text index. With `ANALYZE` / without:

| Query | SQLite page | SQLite count | Postgres page (with `ANALYZE`) |
| --- | ---: | ---: | ---: |
| `xylanh` (10 records) | 141 → 0.7 ms / 141 → 7.3 ms | 138 → 0.7 ms / 140 → 6.3 ms | 1.3 → 1.2 ms |
| `vongbi` (200 records) | 15 → 1.7 ms / 15 → 2.4 ms | 139 → 1.7 ms / 142 → 12 ms | 15 → 13 ms |
| `zzzqqq` (none) | 141 → 0.7 ms / 139 → 4.3 ms | 140 → 0.7 ms / 139 → 3.6 ms | 1.0 → 0.9 ms |
| `chung` (every record) | 0.7 → 0.8 ms / 0.6 → 0.6 ms | 119 → 116 ms / 115 → 121 ms | 0.7 → 0.6 ms |

- Postgres runs the same statement as before; the differences are noise.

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
read only its index of that day, `webhooks_delivery_endpoint_created_idx` (PostgreSQL index-only scan, 2.0 → 1.1 ms at
4 000 deliveries; replaced on 30/12, see [`GET /webhooks`](#get-webhooks-30122026));
the shareable-notes page never reads every visible note (asserted on SQLite by `modules/notes/src/share_plan_tests.rs`).

## Known limits (by impact)

1. **`Idempotency-Key` costs ~¼ of write throughput on SQLite** (without key: 1 290–1 430 req/s): two extra
   statements (claim, save) on the single writer.
2. **Event delivery lags writes on PostgreSQL** (233–242 events/s vs 870–1 000 produced; SQLite 501–554 vs ~1 100).
   9.4 s of ~12 s database time during the drain is the dispatcher's one-event-at-a-time claim
   `UPDATE <module>_events SET claimed_until …` (1.2 ms).
3. Minor: login runs 15 statements, 6 for throttle counters (negligible next to Argon2id).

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
