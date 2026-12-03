- Kernel: the migration column builders (`migration::schema::uuid`, `string_len`, …) take the column name as a
  string and return the kernel's own `schema::Column` instead of the query builder's column type. Chain
  `.primary_key()`, `.unique_key()`, `.default(…)` (a bool, integer or string) and `.extra(…)` by value; pass the
  column straight to `Table::create().col(…)` / `Table::alter().add_column(…)` as before. The generated schema is
  unchanged.
