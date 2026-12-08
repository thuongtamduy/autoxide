- Partner connection status (`last_used_at`, `last_error` in `GET /api/v1/kernel/settings`): a use with the same
  outcome as the last one is written at most once a minute per process, so `last_used_at` can lag by up to a minute;
  a change of outcome, and an explicit connection test, are written at once.
