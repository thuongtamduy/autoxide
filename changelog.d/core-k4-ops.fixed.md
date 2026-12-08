- Kernel tags: merging a tag no longer drops it from a record of another type that has the same id; creating the
  same new tag, or tagging the same record, from concurrent requests no longer fails with a server error on
  PostgreSQL; a description over 500 characters is a validation error instead of a server error.
- Kernel list exports: an export that fails midway no longer leaves a cut CSV file in the file storage.
- `autoxide restore` and `autoxide copy`: a failure after the target was migrated empties the target again, so the
  command can simply be run again; `restore` holds the target's migration lock while it works, and refuses a
  backup whose `files` directory or `database.sqlite` is a symbolic link, or that holds a special file.
- `autoxide serve`: on shutdown, background work (jobs) gets the same `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` (at least
  five seconds) and is then stopped, so the database closes and logs are flushed; the jobs stopped this way are due
  again at once, so another worker runs them without waiting for their lease to end (the stopped run counts as a
  try, so a job stopped every time still reaches the dead-letter queue); a second stop signal exits at once. The
  Kubernetes manifest and the Compose files give the server more time to stop (`terminationGracePeriodSeconds: 60`,
  `stop_grace_period: 45s`): drain + `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` + 10 seconds for background work.
- `autoxide serve`: when the generated password of the first administrator cannot be written, no account is created.
- `autoxide upgrade` checks that it still holds the migration lock right before migrating (after a long backup);
  `autoxide migrate down` takes the migration lock like `up`.
- `autoxide demo` reports an unreadable state file instead of replacing its secrets.
