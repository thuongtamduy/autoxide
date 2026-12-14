- Benchmark tooling: `scripts/bench-seed.sh large` fills every official module's own tables with millions of rows
  (`autoxide task <module>.bench_seed`, binary built with `--features bench-seed`; batched, SQLite and PostgreSQL),
  with neighbour tenants; `scripts/loadtest.sh` gains `LOADTEST_ONLY=modules` (hot paths of every module),
  `LOADTEST_ONLY=plans` (query plans of the main lists) and `LOADTEST_SEEDED` (measure again on a seeded database).
  Numbers in `docs/BENCHMARKS.md`.
