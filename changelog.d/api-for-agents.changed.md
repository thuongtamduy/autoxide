- A signed-in request that sends a query parameter its endpoint does not declare is refused with `400
  unknown_query_parameter`, naming the unknown parameters and the ones the endpoint accepts (`errors[]` has one
  entry per unknown name), instead of the parameter being silently ignored. Public endpoints (OAuth, SCIM,
  inbound webhooks, provider callbacks) still ignore extra parameters, as their standards require.
- The `title` of a Problem is translated by `Accept-Language`, like `detail`.
- MCP `tools/list` no longer lists write tools to a caller with read-only access; calling one is still
  refused with `read_only_access`.
