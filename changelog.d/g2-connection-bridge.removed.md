- Module authors (breaking): the handles of `autoxide_kernel::db` (`TenantRead`, `TenantTx`, `GlobalTx`…) no longer
  implement SeaORM's `ConnectionTrait`, so a SeaORM statement can no longer run on them; query through the handle
  (`find`, `insert`, `update`, `delete`, `sql`). They are still an `Executor` for the kernel functions that join the
  module's transaction (`Outbox::record`, `Principal::require_write_at`…).
- Module authors (breaking): `pagination::fetch_page`, `fetch_page_by`, `fetch_page_tiers`, `total_of`, the module
  `rows` (`lock`, `lock_one`, `lock_one_shared`, `lock_key`, `adjust`) and `TenantContext::database()` are no longer
  public. Page with `Find::page` / `page_by` / `page_tiers`, lock with `for_update` / `Tx::lock_key`, adjust with
  `Update::adjust`, and reach the tenant's data through `tenant.db()`.
