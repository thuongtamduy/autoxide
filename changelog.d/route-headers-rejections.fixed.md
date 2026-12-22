- `Routes::no_store` / `Routes::no_index` now also mark the responses that never reach the route: refused sign-in or
  permission, unknown query parameter, rate and size limits, and idempotent replays.
