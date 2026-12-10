- Module `auth`: on a read-only tenant every way of signing in to an existing account (password, passkey,
  sign-in link, outside provider) now behaves the same whether or not the request names the tenant.
- Module `auth`: a sign-in link opens a session only while the account's password is still the one it had when
  the link was used.
