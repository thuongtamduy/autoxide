- Requests signed with an API key read the key and its permissions in one statement instead of two
  (`GET /api/v1/auth/me` with an API key: 5 → 4 statements). Creating or moving an organization unit no
  longer locks the tenant's root row a second time to check the target is writable (create: 11 → 10
  statements, `kernel_org_units` read 4 → 3 times).
