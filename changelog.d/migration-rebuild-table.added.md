- Migrations: `Plan::rebuild_table` with `Rebuild` gives a table a new shape (type or nullability of a column, primary
  key, constraints) on SQLite and PostgreSQL. It keeps the rows, the rows of other tables that reference them, and the
  indexes and triggers. Use it instead of creating, copying, dropping and renaming a table by hand.
