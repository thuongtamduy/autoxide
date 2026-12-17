- Kernel: the job worker finds the tenants with due jobs by jumping along the tenant index instead of reading every
  due job, so a large backlog of one tenant no longer slows each claim round (Postgres, 100 000 due jobs: 19 ms →
  0.3 ms per round).
- Kernel: `Principal::access_on_many` checks a whole page with a fixed number of queries (at most four), whatever the
  units and owners of its records (a 100-row page over 60 units: up to 215 queries before).
- Bulk import writes batches of 200 rows (was 50) and checks the person who started it again before each batch:
  about 40% faster on 100 000 rows; someone whose access is revoked mid-run gets at most 200 more rows written.
- `Principal::access_on` / `access_on_many` answer `Share` when a record is shared with the caller even if their own
  scope also reaches it; module `notes` therefore shows a shared note in full to a reader who also reaches it by scope.
- SQLite: the job worker runs `PRAGMA optimize` once an hour, so tables that grew while the server runs get planner
  statistics (the shared-records list subquery on 165 000 shares: 27.8 ms → 4.9 ms).
