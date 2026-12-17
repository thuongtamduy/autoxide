- Kernel: `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` (default 60, `0` turns it off) makes PostgreSQL stop a
  statement that runs longer, and end a session left idle inside a transaction that long: a request cancelled by its
  timeout no longer leaves its statement running and holding locks. Migrations, snapshots, backups and tenant copies,
  moves and exports lift it for their own transaction. SQLite ignores it.
