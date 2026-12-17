- Module `auth`: when a role needs two-step sign-in and the account's email is verified, its first second factor (TOTP
  or passkey) needs a `reauth_token` sent by mail (`POST /api/v1/auth/me/reauth`, method `email_link`); the current
  password alone answers 403 `auth.mfa_enrollment_mailbox_required`. Someone who only knows an administrator's password
  can no longer turn on their own authenticator and keep full access.
