- Kernel: `SwitchHook::switch` (the hook of the split / merge switch step) now receives
  `control: &autoxide_kernel::db::AllTenantsTx` instead of `&sea_orm::DatabaseTransaction`. Read and write through the
  `db` layer on that handle (`control.find::<…>()`, `control.insert(…)`, `control.sql(…)`); do not commit it. What the
  hook writes still commits or rolls back with the switch (D-20261201-switch-hook-handle).
