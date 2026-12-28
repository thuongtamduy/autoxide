- `autoxide_kernel::db`: `order_asc` / `order_desc` on a nullable column give the same order on SQLite and PostgreSQL:
  `NULL` counts as the largest value (last ascending, first descending). `order_asc_nulls_first` and
  `order_desc_nulls_last` ask for the other end.
