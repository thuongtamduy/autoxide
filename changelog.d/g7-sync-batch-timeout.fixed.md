- Sync write batch (`POST /api/v1/kernel/sync/batch`): a command still running near the request timeout is cut
  inside the idempotency layer and answers `503` `request_timeout`, so sending the batch again with the same
  `idempotency_key` answers `idempotency_result_unknown` instead of running the write a second time. Commands not
  started before that point answer `503` `request_timeout` without running; sending them again runs them once.
  Before, the whole batch was cut and a resend could repeat a write that had already committed.
- Idempotency: saving the result of a write now finishes even when the request around it is cut (the timeout of
  a sync batch or GraphQL request, or a client that disconnects), so a resend after the key's lock expires gets
  the saved answer instead of running the write again.
