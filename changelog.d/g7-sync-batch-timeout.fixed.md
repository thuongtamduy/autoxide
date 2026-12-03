- Sync write batch (`POST /api/v1/kernel/sync/batch`): a command still running near the request timeout is cut
  inside the idempotency layer and answers `503` `request_timeout`, so sending it again with the same
  `idempotency_key` answers `idempotency_result_unknown` instead of running the write a second time. Commands not
  started before that point answer `503` `request_timeout` without running; sending them again in a new batch runs
  them once. Before, the whole batch was cut and a resend could repeat a write that had already committed.
- Idempotency: once a write with an `Idempotency-Key` starts, it keeps running (up to the request timeout) and its
  result is saved even when the request around it is cut (the timeout of a sync batch or GraphQL request) or the
  client disconnects. A failed save is retried until shortly before the key's lock expires, then the key is kept
  as `idempotency_result_unknown` if that can still be saved. A resend no longer repeats the write in these
  cases; it still can if the database stays unreachable or too slow until the lock expires, or the server stops
  before the save.
