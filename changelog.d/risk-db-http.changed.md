- Write commands with an `Idempotency-Key` that keep running after the client disconnects now count against a shared
  limit of `AUTOXIDE_HTTP_MAX_CONNECTIONS`; a command waits for a free slot (up to the request timeout, then `503
  request_timeout`) before anything is stored.
- A command of the sync write batch (`POST /api/v1/kernel/sync/batch`) that never started because the batch ran out of
  time now answers `503 request_not_started` (send it again with the same key), distinct from a command cut midway
  (`request_timeout`, outcome unknown).
