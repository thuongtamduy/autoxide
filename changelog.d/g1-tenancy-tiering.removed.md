- Kernel (breaking for Rust code outside this repository): the multi-tenant parts only the `autoxide` binary drives
  leave the stable paths for the internal tier `autoxide_kernel::host::…` (the binary reaches them as
  `autoxide_host::…`): `migration::MigrationLock` → `host::migration::MigrationLock`; `tenancy::{Placements,
  NewPlacement, PlacementCheck, PlacementMigrations, PlacementFailure, MigrationReport, SchemaState, UpgradeRun,
  EarlierUpgrade, PlacementMigrationQueue, RegistryWatch}` → `host::tenancy::…`. `DatabaseRegistry::new`,
  `DatabaseRegistry::watch`, `open_databases`, `close_placements`, `placement_storage` and `Modules::placements`
  become the functions `host::tenancy::{registry, watch, open_databases, close_placements, placement_storage,
  placements}`; `DatabaseRegistry::{use_secret_key, use_storage, storage_location, invalidate_placement}` are no
  longer public. Module tests that change a placement use `TestApp::set_placement_country` and
  `TestApp::set_placement_storage`.
