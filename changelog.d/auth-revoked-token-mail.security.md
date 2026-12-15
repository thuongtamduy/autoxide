- Module `auth`: when a refresh token of a session that was already ended (from the session list, by a password
  change, by an administrator…) and not yet expired is sent again, event `auth.revoked_refresh_token_used` is recorded
  and the account owner gets a security mail; it shares the hourly limit of the refresh-token-reuse mail. Nothing is
  recorded when the session ended because its holder signed out with that token. Using a recovery code records
  `auth.recovery_code_used` (`after.remaining`) and mails the owner. The client still gets
  `auth.invalid_refresh_token`. Migration `m0008_refresh_signed_out` adds `signed_out` to `auth_refresh_token`.
