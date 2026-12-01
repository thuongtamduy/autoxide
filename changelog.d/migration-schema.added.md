- Testkit: `schema_snapshot_where` snapshots only the tables a filter keeps, `TableSnapshot::constraints` lists foreign
  keys (both databases) and `CHECK` constraints (PostgreSQL), PostgreSQL column types keep their length
  (`character varying(200)`), and `check_text_snapshot` pins a text file like `check_openapi_snapshot` does.
- The schema each migration leaves behind is pinned per module and database in `xtask/migration-schema/`, checked by a
  test on SQLite and PostgreSQL; `cargo xtask migration-schema [--postgres <url>]` regenerates the files.
