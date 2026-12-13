- Kernel upgrades of helper tables: when the kernel changes a helper table (`<module>_jobs`, `<module>_events`), it
  adds a step `h0001_<what>` to every module whose migration creates that table, right after that migration,
  recorded in the module's own `<module>_migrations` (modules of other repositories included, with no new migration
  of theirs). `migrate status` lists it; `migrate down` and backups treat it like any other step. `rollback --to` follows the
  kernel's release for these steps (also for modules the release file does not track), and reverting the migration
  that creates the table reverts them too.
  Migration names starting with `h` and a digit are reserved for these steps.
- `h0001_jobs_dead_letter_idx`: a partial index on `<module>_jobs` for the dead-letter list of a tenant
  (`GET /api/v1/kernel/dead-letter/jobs`), so it no longer sorts every failed job of the tenant.
