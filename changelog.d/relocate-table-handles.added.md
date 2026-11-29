- Kernel, for module authors:
  - `RelocateTable` gains `copy_into` / `clean_from`, which take `db::AllTenantsTx` instead of the database library's
    transaction. A table that still implements the old `copy` / `clean` keeps working.
  - `RelocationContext::source_snapshot` reads the source tenant during a split or merge.
  - `db::Snapshot` (`TenantDb::begin_snapshot`, `AllTenants::begin_snapshot`) is a read-only view of the database as
    of one moment.
  - `ControlPlane::all_tenants_in` reaches every tenant of a placement's own database.
  - `TenantDb::write_with_retry` reruns a write transaction after a passing conflict.
  - `time::TimeUnit` with `Timestamp::truncate_to` replaces `truncate(jiff::Unit)`.
