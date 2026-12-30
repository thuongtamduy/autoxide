- Kernel (`unstable`): `DatabaseRegistry::shared_storage` and `EntitlementCatalog::counter` return a `Result`: once the
  program has been dropped they answer `shutting_down` instead of "none".
