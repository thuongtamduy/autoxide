- Agent commands that wait for approval: sending the same command again while it waits (same credential, method,
  address and body, also two requests at once) returns the existing approval request instead of recording a new one.
  The request's `summary` carries the full path (`DELETE /api/v1/organizations/unit-types/region`). The OpenAPI
  document now declares the `409` and `503` answers of these commands.
