- MCP: a tool call refused for a passing reason (rate limit, server error, a plan locked to read-only or
  missing the module) is no longer kept by the `Idempotency-Key` layer, so sending it again with the same key
  runs the tool, as REST does. A failed call to a tool that returns a secret no longer replays as "succeeded".
- REST: a write refused because the tenant's plan is temporarily read-only, or does not include the module yet,
  is no longer kept for 24 hours under its `Idempotency-Key`; sending it again after the plan changes runs it.
- Access: `Principal::reaches` and `Principal::home_org` respect the unit fence of an API key, and
  `Principal::bounded_by` keeps the narrower unit fence of the two callers.
- GraphQL: a variable the client did not send, used inside an input object, now leaves that field out instead
  of sending `null` (a `PATCH` no longer clears a value the caller did not mention). A REST page too large for
  one field answers `graphql_response_too_large` instead of `internal_error`; `$` inside a string literal no
  longer counts as a variable use. The sync batch run as a GraphQL field ends its writes before the field's
  deadline.
- Sync batch: an invalid path (space, non-ASCII) fails the batch with 422 before any write runs, `%00` in a
  write's URL is refused like in a REST request, and a write whose answer is too large keeps the other results.
- MCP: an OAuth token never gets an `insufficient_scope` challenge for a tool only password sessions may use,
  and reading a resource that needs a sensitive permission asks for re-confirmation (step-up) like REST.
- GraphQL: the REST `ETag` of each top-level field comes back in `extensions.etags` (by response key), and a
  stale `if_match` error carries the current `etag`, so optimistic locking works through GraphQL as through REST.
- Event stream: reading missed events back no longer uses the write connection (on SQLite the only one).
