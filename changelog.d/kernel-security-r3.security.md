- Sandboxes: creating one with a `role_id` that is not a role of your tenant is refused with `422`
  `tenancy.sandbox_role_not_found` (REST and the MCP tool `kernel.create_sandbox`), instead of making a sandbox nobody
  can enter.
- GraphQL: a small anonymous query could make the server build megabytes of validation errors. Now, before
  validation: only the operation that runs and the fragments it uses are checked (several operations need
  `operationName`, `graphql_operation_required`); a name is at most 256 characters (`graphql_name_too_long`); a query has at most 65,536 names, values and punctuation marks (`graphql_too_many_tokens`), checked before parsing; a query with a block string that is never closed is refused early as `graphql_invalid_query`; comments and line breaks count as tokens; the schema (`__schema`, `__type`) may be asked for once per query, without aliases repeating a field inside it, `__typename` included (`graphql_introspection_repeated`); long text written in an argument no longer counts as complexity;
  fragments nest at most 32 deep; a fragment spread several times counts its root fields each time; and a query writes
  at most twice `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY` (never more than 10,000) fields, fragments, variables, directives and
  arguments, a large variable reused counting again by its size each time, also through every fragment spread (`graphql_too_many_parts`). Unknown fields no longer get
  name suggestions. A response lists at most 50 errors (duplicates removed, long messages cut, also once translated), then one
  `graphql_too_many_errors` saying how many were left out. The output budget counts each object with every field selected on it and the length of its name (aliases and `__typename` included), text as written in JSON, and schema answers; past it one error is reported and the remaining fields are `null`; and a response's `data` is capped at 40 MiB before it is sent (`graphql_response_too_large`). A top-level field not run because the budget was used up reports `graphql_budget_not_started` at its path, and a mutation that ran but whose result was too large or cut reports `graphql_result_omitted` at its top-level field; errors of top-level fields are always kept when the error list is cut. Answers to queries asking only for the schema are cached; building one that is not cached counts as 20 requests against the per-address rate limit (not when introspection is turned off), and the `RateLimit` header of the answer includes them. The standard introspection query of GraphQL clients is accepted (the schema tree may nest 16 deep), and `__schema` and `__type` may be asked together. A field that could not start before the request ran out of time now fails with `request_not_started` (nothing was done; send it again), as in REST; `request_timeout` stays for a field cut midway.
- Events: only events declared about one unit carry a unit (`Delivered::org_id`); a field named `org_id` in the payload
  of another event no longer makes branch-limited receivers (a unit's webhooks, a child unit's automations) take it.
- WebSocket topics (`join`): the caller's right to stay in each joined topic is checked again with the periodic
  recheck (`AUTOXIDE_EVENTS_RECHECK_SECONDS`); a topic no longer allowed is left (an error, then `left`, and the
  others see `offline`).
- Webhooks: a person who entered from another tenant (delegation, support access, platform staff) cannot answer for a
  unit's endpoint (`403 webhooks.owner_outside_tenant`), since such an endpoint would turn itself off at the first
  event. Changing only the description of an endpoint, or turning it off, needs `webhooks.manage` at its unit but no
  longer each event's `stream_permission`, and keeps its owner.
