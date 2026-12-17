- Kernel: the runtime tenant guard reads more SQL the way the databases do. It no longer counts a `tenant_id`
  comparison cast to a type other than `uuid` (`tenant_id::char = $1::char` matched other tenants), the `ON` of
  `DISTINCT ON`, the `WHERE` of a conflict target (also nested: `ON CONFLICT ((id)) WHERE …`), a filter of the
  `SELECT` part of an `INSERT … SELECT … ON CONFLICT DO UPDATE` for the rows the update changes, or a keyword used as
  a name (`AS where`). It keeps the case of quoted names on PostgreSQL (SQLite lowercases ASCII only), splits names,
  dollar-quote tags and whitespace as the databases do, reads `IS DISTINCT FROM` before a `RIGHT JOIN`, and takes an
  alias only when what follows it is readable. It refuses what it cannot read surely: aliases spelled like keywords
  (`"fetch"`, `*`, `AS n(…)`), a tenant table right after `(`, `(TABLE …)` without a filter, `UPDATE OR REPLACE`, a
  PostgreSQL `DO` block, SQL naming a tenant table inside a string or dollar quote, SQLite `#name` parameters and a
  NUL character. It no longer refuses a filtered subquery inside a `LEFT JOIN`'s `ON` or a comment after the last `;`.
