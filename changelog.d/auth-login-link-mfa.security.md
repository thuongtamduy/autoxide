- Auth: signing in with an email link no longer resets an account whose email is not verified yet when that account
  already has a second factor. With TOTP enabled the account keeps its password and TOTP, and the link still asks for
  the code (`202` with `mfa_token`); with only a passkey the link is refused (`403`
  `auth.login_link_passkey_required`) and nothing is removed. When the link does take over an unverified account, it
  now also revokes its pending tokens (such as a pending email change).
- Auth: reporting an email change (`POST /api/v1/auth/email-change/report`) keeps two-step sign-in (TOTP) that was
  turned on before the change (and an older passkey that is the only second step of a role requiring two-step
  sign-in); only what was added since the change is removed.
- Auth: resetting a password by email no longer removes the passkeys of an account whose only second step for a
  role requiring two-step sign-in is a passkey; the account still signs in with its passkey.
