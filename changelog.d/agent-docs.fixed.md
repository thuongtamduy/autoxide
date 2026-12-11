- Documentation: new GraphQL guide with a first query; webhook guide names both local-trial switches
  (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP`, `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`) and sends `Idempotency-Key` in its
  examples; Getting started shows how to create the first unit type and unit; the OpenAPI conventions say that a `4xx`
  answer is replayed for 24 hours under the same `Idempotency-Key`.
