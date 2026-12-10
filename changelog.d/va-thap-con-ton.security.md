- Module `auth`: on a read-only tenant every way of signing in to an existing account (password, passkey,
  sign-in link, outside provider) now behaves the same whether or not the request names the tenant.
- Module `auth`: a sign-in link opens a session only while the account's password is still the one it had when
  the link was used.
- Module `auth`: accepting an invitation, a SCIM role sync and granting a delegation take the module's locks in
  the common order before reading roles, so they queue behind a concurrent role edit; accepting an invitation
  settles the staff-seat count against the roles actually held afterwards.
- Module `auth`: creating an API key and linking an outside sign-in provider check, inside the write, that the
  caller's session is still live; approving a pending API key checks the tenant's plan like creating one.
- Module `files`: `HEAD` on a file's content and on a download address answers with the headers only, without
  reading the content from storage.
