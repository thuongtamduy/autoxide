- Auth: signing in with an email link no longer resets an account whose email is not verified yet when that account
  already has a second factor (an enabled TOTP or a passkey). The account keeps its password, TOTP and passkeys, and
  the link signs in like on a verified account: with TOTP enabled it still asks for the code (`202` with `mfa_token`).
