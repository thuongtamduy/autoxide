- Module `auth`: the account owner gets a security mail (English or Vietnamese) when two-step sign-in is turned on
  or off, recovery codes are replaced, a passkey is added, an API key is created, an outside sign-in (OIDC) is
  linked, or a used refresh token is sent again. Mail is sent after the change commits, once per event (at most one
  refresh-token mail per account per hour), never to a self-registered account with an unverified email, and never
  carries a token, code or API key. Event `auth.refresh_token_reused` now carries `after.session_id`;
  `auth.mfa_disabled` is recorded only when confirmed two-step sign-in is removed and carries `after.locked_out`.
