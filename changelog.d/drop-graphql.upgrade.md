- **GraphQL is gone.** Clients of `/api/v1/graphql` call the REST operation a field was made from (`auth_list_users` is
  `GET /api/v1/auth/users`, listed in `/api/v1/openapi.json`), or the MCP tool. Filters, pagination, permissions and error codes
  are the same there; a read of several things is several requests. Remove the settings `AUTOXIDE_GRAPHQL*`: they do nothing now, and the
  server names them in a warning when it starts.
- Modules in their own repository: remove `Manifest::graphql(…)` and every `autoxide_kernel::graphql::Relation`. Nothing replaces
  them.
