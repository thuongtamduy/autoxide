- Kernel: `MigrationDb::update_by_key(rows, [R::COLUMN.updated()])` lets a migration data step write rows back by
  primary key through a record declared in the migration file, one `UPDATE` per batch of up to 500 rows, the same on
  SQLite and PostgreSQL. Together with `find`, a step that fills a computed column no longer needs hand-written SQL;
  `cargo autoxide check` does not ask for records in `src/migration/` to be listed in `Manifest::records()`. Module
  `auth` fills `name_folded` this way (same result).
