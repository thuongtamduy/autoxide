- Idempotency keys are fenced per run: when a run outlives its lock (the database was unreachable)
  and a resend takes the key over, the old run's late save or give-up no longer overwrites or
  removes the new run's result. `IdempotencyStore::complete` / `abandon` return whether the run
  still held its key.
- Graceful shutdown waits (within `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`) for write commands with an
  `Idempotency-Key` whose client disconnected, so their saved result is not lost.
