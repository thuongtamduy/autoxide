- The first confirmation of a self-registered account's email, sent without a sign-in to that account, now hands the
  account to the mailbox owner: its password, sessions, two-step sign-in, passkeys, API keys and linked providers are
  removed and a mail to choose a password is sent. A sign-in link or a password reset does the same for such an
  account. Until its email is confirmed, a self-registered account cannot turn on TOTP, add a passkey or link a
  provider (`auth.email_verification_required`).
- Confirming a token for a new email address needs a sign-in to that account
  (`auth.verification_sign_in_required`); the token keeps working until then.
- Signing in to a disabled account with the right password answers `auth.invalid_credentials`, like a wrong password.
- Sign-in attempts in progress no longer count as failures: several correct sign-ins at once get at most
  `auth.login_busy` (retry after one second), never a 15-minute lock. A network that signed in successfully before is
  not locked by failures for the email from other networks; IPv6 attempts are counted per /56.
- The public account forms are limited per network and per email even when AUTOXIDE_AUTH_ANTISPAM is off
  (AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR now defaults to 10).
