- Module `auth`: on a read-only tenant every way of signing in to an existing account (password, passkey,
  sign-in link, outside provider) now behaves the same whether or not the request names the tenant.
- Module `auth`: a sign-in link opens a session only while the account's password is still the one it had when
  the link was used.
- Module `auth`: accepting an invitation, a SCIM role sync and granting a delegation take the module's locks in
  the common order before reading roles, so they queue behind a concurrent role edit; accepting an invitation
  settles the staff-seat count against the roles actually held afterwards.
- Module `auth`: creating an API key, approving a pending one and linking an outside sign-in provider check, inside
  the write, that the caller's session is still live.
- Module `auth`: the plan feature `auth.api_keys` is checked when a key is created, approved and used: when the
  tenant's plan drops it, keys answer `403 feature_not_enabled` until the feature is back.
- Module `auth`: creating a SCIM group mapping and approving a SCIM group member need the plan feature `auth.scim`,
  like SCIM tokens; removing a mapping and listing do not.
- Module `auth`: a two-step sign-in starts only while what the user just proved (password, sign-in link, outside
  provider link) still holds; disabling an account also ends its pending two-step sign-ins.
- Module `files`: `HEAD` on a file's content and on a download address answers with the headers only, without
  reading the content from storage.
