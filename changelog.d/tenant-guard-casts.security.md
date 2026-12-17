- Kernel: the runtime tenant guard reads more SQL the way the databases do. It no longer counts a `tenant_id`
  comparison cast to a type other than `uuid` (`tenant_id::char = $1::char` matched other tenants), the `ON` of
  `DISTINCT ON`, a filter of the `SELECT` part of an `INSERT … SELECT … ON CONFLICT DO UPDATE` for the rows the update
  changes, or a keyword used as a name (`AS where`); it keeps the case of quoted names on PostgreSQL, splits names with
  characters outside ASCII and `$` as the databases do, and refuses what it cannot read surely: unreadable aliases
  (quoted keywords, `*`, `AS n(…)`), `(TABLE …)` without a filter, `UPDATE OR REPLACE`, a Postgres `DO` block, SQL
  naming a tenant table inside a string or dollar quote, and a NUL character.
