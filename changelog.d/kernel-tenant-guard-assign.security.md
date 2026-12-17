- Kernel: the runtime tenant guard reads hand-written SQL more strictly: a statement on a tenant handle may only write
  the handle's own tenant into `tenant_id` (`UPDATE … SET`, row-value `SET (…)`, `ON CONFLICT … DO UPDATE`,
  `INSERT … SELECT`, `INSERT … VALUES … UNION`), and statements it cannot read surely are refused: a schema-qualified
  tenant table, a string as a table name, SQLite named parameters (`:a`, `@a`, `$a`), Postgres `U&"…"` names.
  SQLite `?NNN` parameters and `[name]` / `` `name` `` identifiers are read as SQLite reads them.
