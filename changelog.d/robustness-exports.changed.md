- Job queue: a job runner can implement `JobHandler::gave_up`, called once a job fails for good (its last attempt
  failed, or the worker stopped during it); jobs that land in the dead-letter queue after a crash now also finish
  their tracking row. A runner error with code `tenant_moving` puts the job back for later without counting the run.
- `Later::get()` returns `Result<Option<_>, Error>`: `shutting_down` once the program that published the trait has
  been dropped, no longer the same `None` as "nobody publishes it".
