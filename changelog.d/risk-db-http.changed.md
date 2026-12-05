- Write commands with an `Idempotency-Key` (they keep running after the client disconnects) now count against a shared
  limit of `AUTOXIDE_HTTP_MAX_CONNECTIONS`: over it a new command answers `503 request_not_started` with `Retry-After`
  and nothing is kept, so sending it again with the same key runs it. A retry of a command already running or done
  still answers at once (409 or the stored result).
- A command of the sync write batch (`POST /api/v1/kernel/sync/batch`) that never started because the batch ran out of
  time now answers `503 request_not_started` (send it again with the same key), distinct from a command cut midway
  (`request_timeout`, outcome unknown).
