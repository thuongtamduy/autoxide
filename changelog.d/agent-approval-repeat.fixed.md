- Agent commands that wait for approval: the approval hash covers the full request path (two modules with the same path tail no longer share requests), and sending the same command again while it waits (same credential, method,
  address and body, also two requests at once) returns the existing approval request instead of recording a new one.
  The request's `summary` now carries the full path (`DELETE /api/v1/organizations/unit-types/region`).
