- SQLite: the migration lock file sits next to the database file when `DATABASE_URL` holds `%XX` sequences (`my%20app`),
  so every spelling of the same file shares one lock, and no directory named after the undecoded path is created.
