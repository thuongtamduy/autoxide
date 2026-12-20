- Kernel: the runtime tenant guard ties a filter in an outer join's `ON` to that join's own `FROM` item, not to its
  name (SQLite lets two `FROM` items share a name); refuses the Postgres dump functions and views written with a schema
  (`pg_catalog.pg_stats`), the Postgres functions that run SQL given as a string (`query_to_xml`, `cursor_to_xml`,
  `ts_stat`, `ts_rewrite`, `dblink`) or read data files, pages, WAL and logical decoding (`pg_read_file`,
  `get_raw_page`, `bt_page_items`, `lo_import`, `pg_logical_slot_get_changes`, `pg_get_wal_block_info`), a Postgres
  function named like a join word (`natural(…)`) read as a join, the SQLite "contains" index of a tenant table read in
  any form other than the exact one the kernel's search builds (or named in a string, as `fts5vocab` takes it) and its
  shadow tables (the table of an index is read from the live schema, not guessed from its name), a CTE named like a
  tenant table, an FTS5 table whose table cannot be read from the schema, the Postgres catalog views and functions
  that count or size every tenant's rows (`pg_class`, `pg_stat_user_tables`, `pg_stat_get_*`, `pg_relation_size`) or show
  other sessions' statements (`pg_stat_activity`), the
  SQLite tables that hold samples or raw pages of every table (`sqlite_stat4`, `sqlite_dbpage`,
  `dbstat`), and two Postgres strings in a row; decodes escapes in `E'…'` strings before looking
  for a tenant table's name; and refuses, instead of failing, a statement that starts with `)`.
- Kernel: the runtime tenant guard accepts an `INSERT … VALUES` in a CTE without `RETURNING`, a set operation of
  bracketed queries used as a `FROM` item (`((SELECT …) UNION ALL (SELECT …)) u`), and an `AS` alias on the tenant
  value in the select list of `INSERT … SELECT`, an alias equal to the table's own name (`FROM t t`), and
  `excluded.tenant_id = t.tenant_id`, and a join after `NATURAL LEFT JOIN`. Its error now says whether the statement uses a form the guard cannot read or
  which table lacks a filter it can read.
