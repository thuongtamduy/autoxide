- Kernel: hand-written SQL (`db.sql`) refuses statements that change the pooled connection's session or control
  the transaction (`SET`, `RESET`, `BEGIN`, `COMMIT`, `DO`, `CALL`, SQLite `PRAGMA` / `ATTACH`, `set_config`,
  session-level advisory locks); a read handle can no longer turn its read-only guard off this way.
