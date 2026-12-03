- Sync write batch (`POST /api/v1/kernel/sync/batch`): a command still running near the request timeout is cut
  inside the idempotency layer and answers `503` `request_timeout`, so sending the batch again with the same
  `idempotency_key` answers `idempotency_result_unknown` instead of running the write a second time. Commands not
  started before that point answer `503` `request_timeout` without running; sending them again runs them once.
  Before, the whole batch was cut and a resend could repeat a write that had already committed.
