- Auth: losing the last second factor (turning off TOTP yourself, an administrator turning off two-step sign-in,
  removing the last passkey, or a password change or reset that removes the passkeys) now ends the account's activated
  eligible roles and withdraws the record shares made with them. Activating a role that requires two-step sign-in fails
  with `auth.role_requires_mfa` while the account has no second factor.
