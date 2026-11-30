- Module `auth`: every REST endpoint now uses the kernel's `#[endpoint]` routes and `Schema` / `Params` / `Validate`
  (sign-in, sessions, users, roles, memberships, invitations, delegations, support access, guardrails, sign-in links,
  phone sign-in, OIDC and SCIM), and its MCP tool inputs the kernel's `Schema` / `Validate`. The REST API, the MCP
  tools, the SCIM 2.0 wire format, the error codes and the `Cache-Control: no-store` of every answer are unchanged.
- Kernel: `response::WithStatus` answers `{"data": …}` with a 2xx status the handler picks at run time (a fixed status keeps `Data`, `Created`, `Accepted`, `Queued` or `NoContent`).
