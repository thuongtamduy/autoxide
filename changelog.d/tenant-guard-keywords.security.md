- Kernel: the runtime tenant guard now refuses hand-written SQL that could read or write another tenant's rows while
  looking filtered: an unquoted column named like a clause keyword (Postgres `set`, `values`; SQLite `do`, `left`,
  `natural`, `window`, `end`) followed by `OR`, a filter inside a `CASE … END` or a `BETWEEN … AND`, a column
  named `conflict` in a `LEFT JOIN`'s `ON`, a number glued to `or` (`0or`), a Postgres table name longer than
  63 bytes (Postgres cuts it to an existing table), and a Postgres `'…'` string holding a backslash (read differently
  when `standard_conforming_strings` is `off`).
- Kernel: the runtime tenant guard also refuses: a filter inside Postgres `ARRAY[…]` or next to `WITHIN GROUP`,
  `UNION` inside brackets that do not open a query block, Postgres `MERGE`, two `DO UPDATE` in one block, a tenant
  table after `IN`, the Postgres alias `values (…)`, SQLite join words in a non-standard order (`LEFT OUTER OUTER`,
  `FULL LEFT`), the SQLite aliases `fetch` / `for` / `offset` before `NOT INDEXED` / `INDEXED BY`, and a NUL character
  inside a comment or string, a keyword used as a column after `.` (`v.end`, `v.and`, `g.where`), a column named
  `within` before `GROUP BY`, `tenant_id` listed twice in an `INSERT`, and SQLite parameters such as `$$` or `:$`.
  Postgres tenant tables whose names hold capital letters are now guarded.
- Kernel: a tenant filter in a join's `ON`, or inside the brackets of a `FROM` item, now counts only for the tables of
  that join: the databases resolve its names there, so it never filtered a table listed before a comma, outside the
  brackets, or in an outer query.
- Kernel: the runtime tenant guard refuses `*`, `v.*` and Postgres `(v).*` in the select list of `INSERT … SELECT` or
  in a `VALUES` row (they expand to several columns, so the value written to `tenant_id` is not the one checked), and
  guards views (and Postgres materialized views) that have a `tenant_id` column.
- Kernel: on a tenant handle the runtime tenant guard refuses the Postgres functions and views that read every table
  without naming one (`table_to_xml`, `schema_to_xml`, `database_to_xml`, `pg_stats`, `pg_statistic`), reads the
  middle part of a three-part name (`s.end.flag`) as a name, and checks an `INSERT` of many `VALUES` rows in time
  linear in the number of rows.
