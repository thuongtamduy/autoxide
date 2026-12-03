- Kernel: migrations can be written as `autoxide_kernel::migration::Migration`: `up` and `down` record steps in a
  `Plan` (`create_table(Table::new(…))`, `alter_table(Alter::table(…))`, `create_index(Index::new(…).on(…))`,
  `drop_table`, `sql`, `sql_for(DatabaseBackend, …)`, `data(DataStep)`), and the kernel runs them in the
  migration's transaction on both databases. A data step gets `db::MigrationDb` for hand-written SQL. Migrations
  written with `MigrationTrait` / `SchemaManager` keep working until every built-in module has moved.
