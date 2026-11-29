- Fault tests on SQLite and PostgreSQL: a connection lost in the middle of a transaction, a database restart, a full
  disk, and a process killed while running a job, delivering an event, migrating or backing up. The system recovers by
  itself without losing or doubling finished work; the results are in "Fault tests" of `docs/CAPACITY.md`.
