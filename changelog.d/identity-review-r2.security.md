- Module `auth`: asking for or granting support access with a role now needs every permission of that role at
  least as widely as the role gives it (unit and depth at the root of the platform tenant), not only the
  permission name; a grant made from a request keeps only what the staff member still holds that widely.
- Module `auth`: granting a delegation to a child tenant needs the same right as giving the role
  (403 `auth.role_beyond_you`): holding `auth.delegations.manage` alone no longer opens a role's permissions
  in a child tenant.
- Module `auth`: a guardrail set on a tenant also ends a "view as" session whose viewer it takes
  `auth.view_as` from, on the next request.
- Module `files`: a direct upload link writes to a staging object; confirming copies it to the file's place
  while checking its size and SHA-256. The link, still valid after the confirmation, can no longer change the
  content of a confirmed file.
