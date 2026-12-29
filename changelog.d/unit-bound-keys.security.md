- An API key bound to an organization unit (`org_id`) manages only staff and service accounts that hold a role and hold every
  role in that unit or the units below it, in REST and MCP: changing, disabling or deleting the account, its first password,
  sessions, verification mail, phone, MFA, passkeys, API keys and identity verification. For any other account it gets 403
  `auth.target_has_more_permissions`.
