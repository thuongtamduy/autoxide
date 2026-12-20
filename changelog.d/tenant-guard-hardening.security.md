- Kernel: the runtime tenant guard ties a filter in an outer join's `ON` to that join's own `FROM` item, not to its
  name (SQLite lets two `FROM` items share a name); refuses the Postgres dump functions and views written with a schema
  (`pg_catalog.pg_stats`), the Postgres functions that run SQL given as a string (`query_to_xml`, `cursor_to_xml`,
  `ts_stat`, `ts_rewrite`, `dblink`) or read data files and pages (`pg_read_file`, `pg_read_binary_file`,
  `get_raw_page`), the SQLite tables that hold samples or raw pages of every table (`sqlite_stat4`, `sqlite_dbpage`,
  `dbstat`), and two Postgres strings in a row; decodes escapes in `E'…'` strings before looking
  for a tenant table's name; and refuses, instead of failing, a statement that starts with `)`.
- Kernel: the runtime tenant guard accepts an `INSERT … VALUES` in a CTE without `RETURNING`, a set operation of
  bracketed queries used as a `FROM` item (`((SELECT …) UNION ALL (SELECT …)) u`), and an `AS` alias on the tenant
  value in the select list of `INSERT … SELECT`, and an alias equal to the table's own name (`FROM t t`).
