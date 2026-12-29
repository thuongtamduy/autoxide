- SCIM provisioning in module `auth`: the endpoints under `/api/v1/auth/scim`, their MCP tools, the permissions
  `auth.scim.read` and `auth.scim.manage`, the plan feature `auth.scim`, the events `auth.scim_*`, the error codes
  `auth.scim_*`, the work inbox source `auth.scim_unmapped_groups` and the notice
  `notifications.scim_token_expiring`. Invitations, the users API, sign-in through an OpenID Connect provider and
  API keys stay.
- **Breaking (Rust):** `ActorKind::Scim`, and `Reply::content_type` (feature `unstable`), which only SCIM used.
