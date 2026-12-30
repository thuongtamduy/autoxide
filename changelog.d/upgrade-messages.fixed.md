- `autoxide upgrade --dry-run` creates nothing when the SQLite file does not exist yet (it left an empty database, a lock
  file and the directory), and says that it plans a new install.
- Opening a SQLite database whose write lock another process holds says so, instead of "pool timed out" or a report that
  the database cannot be reached.
- `autoxide migrate down` warns when `migrate up` of the same program would refuse the database afterwards, and that refusal
  names `migrate down` as a possible cause. A failed `autoxide upgrade` says how to run again without a second backup.
