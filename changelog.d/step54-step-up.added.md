- Module `auth`: a workspace can require a passkey or an authenticator code for sensitive actions
  (`auth.step_up = multi_factor`; the `step_up_required` challenge then carries `acr_values="mfa"` per
  RFC 9470) and mark more permissions as sensitive (`auth.step_up_permissions`). Access tokens carry `acr`.
- Module `auth`: a membership can carry conditions — allowed IP ranges and working hours in a time zone
  (`conditions` in `PUT /api/v1/auth/users/{id}/memberships` and the `set_memberships` tool). Outside them the
  roles of that unit give no permission, checked on every request, also for the user's API keys.
