- GraphQL: `POST /api/v1/graphql`, the settings `AUTOXIDE_GRAPHQL*`, the error codes `graphql_*`, the command
  `autoxide graphql-schema` and `docs/schema.graphql`. It only ran the REST handlers again; REST with OpenAPI and
  MCP do everything it did.
- **Breaking (Rust):** `Manifest::graphql`, `autoxide_kernel::graphql::Relation` and `unstable::graphql`.
