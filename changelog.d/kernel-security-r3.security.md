- Sandboxes: creating one with a `role_id` that is not a role of your tenant is refused with `422`
  `tenancy.sandbox_role_not_found` (REST and the MCP tool `kernel.create_sandbox`), instead of making a sandbox nobody
  can enter.
- GraphQL: a query may write at most twice `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY` fields, fragments, variables, directives
  and arguments in all, unused fragments included (`graphql_too_many_parts`, refused before validation); a name may
  be at most 256 characters (`graphql_name_too_long`). Only the operation that runs and the fragments it uses are
  validated; a document with several operations needs `operationName` (`graphql_operation_required`), and a response lists at most 50 errors (duplicates
  removed) followed by one `graphql_too_many_errors` that says how many were left out. A small anonymous query could
  otherwise make the server answer megabytes of validation errors.
- Events: only events declared about one unit carry a unit (`Delivered::org_id`); a field named `org_id` in the payload
  of another event no longer makes branch-limited receivers (a unit's webhooks, a child unit's automations) take it.
- WebSocket topics (`join`): the caller's right to stay in each joined topic is checked again with the periodic
  recheck (`AUTOXIDE_EVENTS_RECHECK_SECONDS`); a topic no longer allowed is left (an error, then `left`, and the
  others see `offline`).
- Webhooks: a person who entered from another tenant (delegation, support access, platform staff) cannot answer for a
  unit's endpoint (`403 webhooks.owner_outside_tenant`), since such an endpoint would turn itself off at the first
  event. Changing only the description of an endpoint, or turning it off, needs `webhooks.manage` at its unit but no
  longer each event's `stream_permission`, and keeps its owner.
