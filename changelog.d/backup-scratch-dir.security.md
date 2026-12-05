- Backups: the temporary directory a backup or restore builds the SQLite copy in is now created new, with
  mode `0700` from the start, under a name not derived from the backup id; a path that already exists
  (directory or symlink) is refused instead of reused.
