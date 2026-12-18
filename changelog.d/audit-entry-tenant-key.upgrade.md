- Module `audit`: migration `m0006_entry_tenant_key` changes the primary key of `audit_entry` to `(tenant_id, id)`. On
  PostgreSQL it builds one unique index and swaps the key in place, locking the table: it first waits for running
  transactions on audit entries (e.g. a long export) to end, and new reads and writes of audit entries queue behind it
  until it is done (the work itself measured 0.55 s for 1 million entries, 0.7 s back down). On SQLite it rebuilds the
  table, holding the only write connection throughout (measured 16–17 s for 1 million entries; time grows with the log).
  Servers of the previous version cannot write audit entries once it has run (their events are retried): stop them
  before `autoxide migrate up --all`, or replace them right after it.
