- SQLite: the migration lock file sits next to the database file when `DATABASE_URL` holds `%XX` sequences (`my%20app`),
  so every spelling of the same file shares one lock, and no directory named after the undecoded path is created.
- SQLite: `DATABASE_URL` is refused when it means an in-memory database written with `%XX` sequences or `vfs=memdb`, and
  when it holds a SQLite `file:` URI: write the file path (`sqlite://data/autoxide.sqlite`).
