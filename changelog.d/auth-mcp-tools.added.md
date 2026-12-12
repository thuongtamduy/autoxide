- Module `auth`: MCP tools for administrators and AI agents — `get_user`, `delete_user`, `end_user_sessions`,
  `remove_user_passkey`, `remove_user_passkeys`, `list_emergency_accounts`, `list_end_users`,
  `get_end_user`, `update_end_user`, `list_all_api_keys`, `revoke_any_api_key`, `list_service_account_api_keys`,
  `delete_service_account`, `get_oidc_provider`, `applied_guardrails`, `set_guardrail`,
  `remove_guardrail`, `list_delegations`, `revoke_delegation`, `resend_invitation`, `create_scim_group_mapping`, `delete_scim_group_mapping`,
  `approve_scim_group_member`, `revoke_scim_token`. Each runs the same service with the same
  permission as its REST endpoint; risky writes wait for a person's approval when an AI agent calls.
- OpenAPI: `POST /api/v1/privacy/me/requests` and `PUT /api/v1/privacy/me/consents/{purpose_id}` list the `403`
  response `privacy.not_a_person` (a service account has no personal data of its own).
