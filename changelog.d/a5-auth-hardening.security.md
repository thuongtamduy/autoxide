- Module `auth`: consecutive wrong second-factor codes (TOTP or recovery code) are counted per account in the
  database, across sign-in, re-authentication, turning two-step sign-in off and new recovery codes. After 5 in a row,
  codes are not checked for 5 minutes, doubling with each further wrong code up to a day (429 `auth.mfa_locked`,
  event `auth.mfa_locked`); a right code resets the count, and an administrator resetting two-step sign-in clears it.
- Module `auth`: changing a password applies only if the password checked is still the stored one, and a password
  reset uses its token in the same transaction that writes the new password, so a concurrent change and reset never
  both apply.
- Module `auth`: changing a password (in every mode), resetting it and disabling an account revoke every pending
  password-reset, sign-in link, re-authentication and email-verification token, open MFA sign-in step, unfinished
  passkey ceremony and unused view-as consent code of the account.
- Module `auth`: sessions, API keys, OAuth tokens, SCIM tokens, delegations and support grants are checked against
  the latest committed data, so a revocation takes effect on the next request even with a lagging read replica.
