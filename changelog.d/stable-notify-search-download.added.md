- Rust API for modules: `autoxide_notifications::api` (and its `testing::FakeNotifier`) is now stable, like
  `autoxide_files::api`.
- Rust API for modules: text search is stable, at `autoxide_kernel::search`. `TextSearch::matches` gives the search as a
  condition, for a list sorted by another column and for counts; a rare word still goes through the text index on SQLite
  and PostgreSQL.
- Rust API for modules: `autoxide_kernel::http::{StreamedDownload, IsHead}` are stable. New `RangeRequest` reads the
  `Range` and `If-Range` of a request; `StreamedDownload::resumable` answers them, so an interrupted download can resume.
- Rust API for modules: `MigrationDb::insert_many` adds rows from a migration's data step.
