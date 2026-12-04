- Event contract: `autoxide events-manifest` prints the catalog of events (name, module, scope, the permission to
  receive it, stability, deprecation), kept in `docs/events.json`. A module deprecates an event with
  `EventInfo::deprecated(since, successor)`; `GET /api/v1/webhooks/events` shows it in the new `deprecated` field.
- `cargo xtask api-diff` also compares the event catalog, the webhook request (`webhooks` in `docs/openapi.json`) and
  the `x-public`, `x-buyers`, `x-approval`, `x-idempotency`, `x-stability` and `x-permissions` extensions of each
  operation with the last release. Changes to experimental operations, tools and events are reported as warnings
  only. `docs/COMPATIBILITY.md` gives the rules for events, webhooks and the OpenAPI extensions.
