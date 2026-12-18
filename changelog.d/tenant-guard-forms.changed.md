- Kernel: the runtime tenant guard accepts more valid hand-written SQL: `INSERT … WITH … SELECT`,
  `tenant_id = ($1)`, Postgres `tenant_id = CAST($1 AS uuid)`, SQLite `==` and `COLLATE BINARY | NOCASE | RTRIM`,
  Postgres `TABLESAMPLE`, SQLite `INDEXED BY` / `NOT INDEXED`, `ONLY (t) n`, a tenant table inside the brackets of a
  `FROM` item with no alias after them (`FROM (a n JOIN b g ON …)`), quoted names equal to keywords
  (`FROM t "order"`), and Postgres `FOR UPDATE | SHARE OF <table>`. A column named like a keyword must be quoted where
  the guard cannot tell keyword from name (Postgres `set` outside `UPDATE … SET`).
