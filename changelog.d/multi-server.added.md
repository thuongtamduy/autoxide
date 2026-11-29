- `docs/CAPACITY.md`: how much one server carries on SQLite and PostgreSQL, when to move to PostgreSQL, tenants per
  server and suggested setups. A new test runs three servers (separate connection pools, workers and event
  dispatchers) on one database, on SQLite and PostgreSQL: migrations, jobs, schedules and per-subscriber event
  deliveries each happen exactly as often as they should.
