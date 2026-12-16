- Administrators without two-step sign-in lose their permissions after the upgrade (403 `mfa_enrollment_required`)
  until they turn it on (`POST /api/v1/auth/me/mfa/totp`, or add a passkey); automations using an administrator's API
  key stop with the same error. Turn on two-step sign-in for every administrator before upgrading, or afterwards.
