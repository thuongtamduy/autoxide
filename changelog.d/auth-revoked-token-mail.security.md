- Module `auth`: when a refresh token of a session that was already ended (from the session list, by a password
  change, by an administrator…) and not yet expired is sent again, event `auth.revoked_refresh_token_used` is recorded
  and the account owner gets a security mail (at most one per account per hour). Nothing is recorded when the session
  ended because the holder of its live token signed out with it. Using a recovery code records
  `auth.recovery_code_used` (`after.remaining`) and mails the owner. The client still gets
  `auth.invalid_refresh_token`; a refresh that loses a race with sign-out or revocation now gets it too, instead of
  `auth.refresh_token_reused`. Migration `m0008_refresh_signed_out` adds `signed_out` to `auth_refresh_token`.
