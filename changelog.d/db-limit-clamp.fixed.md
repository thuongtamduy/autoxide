- Kernel: `Find::limit` with a value above `i64::MAX`, and a `within` time limit too large for the clock on SQLite,
  no longer panic.
