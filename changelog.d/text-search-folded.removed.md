- Kernel `db`: `Col::contains` and `Col::starts_with`, which lowercased in SQL and so gave different results on
  SQLite and Postgres for non-ASCII letters. Store the column folded (`search::fold`) when writing and filter it
  with `contains_verbatim(&fold(text))` / `starts_with_verbatim(&fold(text))`.
