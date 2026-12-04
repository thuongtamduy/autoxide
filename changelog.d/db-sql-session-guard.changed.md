- Kernel: hand-written SQL (`db.sql`) runs one statement per call and refuses statements that change the pooled
  connection's session or control the transaction (`SET`, `BEGIN`, `COMMIT`, `DO`, `CALL`, `DECLARE`,
  `CREATE TEMP`, SQLite `PRAGMA` / `ATTACH`, `set_config`, session-level advisory locks, functions that run SQL
  held in a string). This is a secondary check that catches a module author's mistake early, not a security
  boundary: the SQL text is written by module code, never taken from a caller.
