- Documentation: new GraphQL guide with a first query; webhook guide names both local-trial switches
  (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP`, `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`) and sends `Idempotency-Key` in its
  examples; Getting started shows how to create the first unit type and unit; the OpenAPI conventions say that a `4xx`
  answer is replayed for 24 hours under the same `Idempotency-Key`.
  Getting started says every tenant starts with the unit type `tenant` and a root unit named `Default`, created on the
  first request that touches the organization tree. `autoxide doctor` reports OAuth for MCP as the check
  `auth.mcp_oauth`, with the issuer when on and a hint naming the two settings when off.
