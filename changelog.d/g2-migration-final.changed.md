- Module migrations are written only as `autoxide_kernel::migration::Migration`: `up` and `down` record steps in a
  `Plan` (data steps as `DataStep`). `MigrationTrait`, `MigrationName` and `SchemaManager` are removed, and
  `migration::prelude` no longer re-exports `sea_query`, `sea_orm` or `async_trait` — it holds only the kernel's
  migration types and `schema`. A migration list is a `Vec<Box<dyn Migration>>`. Existing databases keep working:
  the history table `<module>_migrations` is unchanged.
- The `auth` module's migrations moved to `Plan`; the schema they build is unchanged on both databases.
