- Kernel: `job::Claim::claim` takes the kernel's `Database` and `job::claim_for` takes `config::DatabaseBackend`
  instead of SeaORM types.
- Test kit: `TestDatabase::connect` returns the kernel's `Database`, `TestDatabase::backend` returns
  `config::DatabaseBackend`, and `schema_snapshot` / `schema_ownership_violations` take `&Database`;
  `bench_seed::insert_all` (SeaORM entities) is removed in favour of `insert_records`.
