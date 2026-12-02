- Kernel `db`: `read_latest()` on `tenant.db()`, the control plane and `all_tenants` reads the latest committed
  data (never a lagging read replica) without opening a write transaction, so on SQLite it no longer waits for —
  or holds — the single write connection. It cannot write. Modules `webhooks` and `catalog` use it.
