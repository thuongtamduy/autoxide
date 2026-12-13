- Module `auth`: MCP tools `activate_role`, `list_my_role_activations`, `get_my_role_activation`,
  `end_my_role_activation`, `list_role_activations`, `mark_emergency_account`, `unmark_emergency_account`,
  `list_oauth_grants`, `revoke_oauth_grant`, `list_child_tenants`, `resend_email_verification`,
  `resend_user_email_verification`, `list_user_passkeys`, `list_guardrails`, `list_scim_groups`,
  `list_scim_group_mappings` and `list_scim_tokens`. Each runs the same service with the same permission as its REST
  endpoint; tools that need a password session are not offered to API keys and OAuth clients.
- Module `auth`: read-only permissions `auth.passkeys.read`, `auth.guardrails.read`, `auth.scim.read` and
  `auth.oauth_grants.read`. `GET /api/v1/auth/users/{id}/passkeys`, `GET /api/v1/auth/guardrails`,
  `GET /api/v1/auth/scim/tokens`, `GET /api/v1/auth/scim/groups`, `GET /api/v1/auth/scim/group-mappings` and
  `GET /api/v1/auth/oauth-grants` accept the read permission or the matching `.manage` one;
  `GET /api/v1/auth/delegations/tenants` accepts `auth.delegations.read` or `auth.delegations.manage`.
