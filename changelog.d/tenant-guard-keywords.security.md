- Kernel: the runtime tenant guard now refuses hand-written SQL that could read or write another tenant's rows while
  looking filtered: an unquoted column named like a clause keyword (Postgres `set`, `values`; SQLite `do`, `left`,
  `natural`, `window`, `end`) followed by `OR`, a filter inside a `CASE … END` or a `BETWEEN … AND`, a column
  named `conflict` in a `LEFT JOIN`'s `ON`, a number glued to `or` (`0or`), a Postgres table name longer than
  63 bytes (Postgres cuts it to an existing table), and a Postgres `'…'` string holding a backslash (read differently
  when `standard_conforming_strings` is `off`).
