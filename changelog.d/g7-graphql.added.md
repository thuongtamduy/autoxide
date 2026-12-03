- GraphQL at `POST /api/v1/graphql`: the schema is projected from the OpenAPI document (every JSON
  operation is a `Query` or `Mutation` field named by its `operationId`) and each field runs the REST
  handler with the caller's credentials — same permissions, tenant, rate limits, idempotency
  (`idempotency_key`) and agent approval. Lists are forward-only Relay connections; errors carry the
  REST `code` in `extensions.code`. Limits and switches: `AUTOXIDE_GRAPHQL`,
  `AUTOXIDE_GRAPHQL_INTROSPECTION`, `AUTOXIDE_GRAPHQL_MAX_DEPTH`, `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY`,
  `AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS`, `AUTOXIDE_GRAPHQL_MAX_BODY_BYTES`. The schema is kept in
  `docs/schema.graphql` (`autoxide graphql-schema`); modules may add batched relations with
  `Manifest::graphql`. Guide: `docs/guides/graphql.md`.
