- Kernel: the runtime tenant guard reads hand-written SQL more strictly. A statement on a tenant handle may only
  write the handle's own tenant into `tenant_id` (`UPDATE … SET`, row-value `SET (…)`, `ON CONFLICT … DO UPDATE`,
  `INSERT … SELECT`, `INSERT … VALUES … UNION`). A tenant filter counts only for the table it really filters: in the
  `WHERE` / `ON` of the same query block (each subquery, CTE body and `UNION` part is its own block), standing alone
  (not beside an unbracketed `OR`, not under `NOT`, not part of a larger expression), and in a `LEFT JOIN`'s `ON` only
  for the joined table. Statements it cannot read surely are refused: `RIGHT` / `FULL` joins, joins nested without
  brackets, a schema-qualified tenant table, a string as a table or column name, SQLite named parameters and `?NNN`
  mixed with `?`, several statements in one, Postgres `U&"…"` names, `REPLACE INTO`.
