- Module `auth`: tenant setting `auth.sso_only` signs staff in only through the tenant's sign-in providers (OpenID
  Connect): password, email sign-in links and passkeys answer 403 `auth.sso_required`, and no password-reset or
  sign-in-link mail is sent. Emergency (break-glass) accounts keep every way in; end users are not affected.
