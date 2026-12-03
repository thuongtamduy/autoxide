- Sync write batch (`POST /api/v1/kernel/sync/batch`): a command still running near the request timeout is cut
  inside the idempotency layer and answers `503` `request_timeout`, so sending it again with the same
  `idempotency_key` answers `idempotency_result_unknown` instead of running the write a second time. Commands not
  started before that point answer `503` `request_timeout` without running; sending them again in a new batch runs
  them once. Before, the whole batch was cut and a resend could repeat a write that had already committed.
- Idempotency: once a write with an `Idempotency-Key` starts, it runs to the end and its result is saved even when
  the request around it is cut (the timeout of a sync batch or GraphQL request) or the client disconnects; saving
  is retried a few times, then falls back to storing `idempotency_result_unknown`. A resend after the key's lock
  expires no longer runs the write again in these cases.
