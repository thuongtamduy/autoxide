- Module `auth`: `If-Match` / `ETag` on `DELETE` of `users/{id}`, `end-users/{id}`, `roles/{id}`,
  `service-accounts/{id}` and `oidc-providers/{id}`, on `PATCH` of `end-users/{id}` and `oidc-providers/{id}`, and on
  `PUT` of `users/{id}/roles` and `users/{id}/memberships` (the version of the user), and on `PUT` / `DELETE`
  of `guardrails/{tenant_id}`, `roles/{id}/activation` and `users/{id}/phone`, whose `PUT` also takes
  `If-None-Match: *`. Without the header they work as before, except an AI agent's command that waits for approval,
  which must send it.
- Module `auth`: the MCP tools of these commands, `auth.replace_role`, `auth.update_service_account`, `auth.update_user`
  and `auth.update_end_user` take `version`.
- Module `auth`: `GET /api/v1/auth/users/{id}/phone` (MCP `auth.get_user_phone`) no longer requires `auth.read_personal`:
  without it the numbers are masked. The answer carries the `version` that changing or removing the number needs.
- Module `auth`: `created_at` of a membership no longer changes when the person's roles are replaced and the role stays.
- Module `auth`: merging a tenant brings its sign-in providers turned off with nobody answering for them; turning one on
  needs `confirm_source`.
