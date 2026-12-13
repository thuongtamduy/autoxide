- Module `auth`: a SCIM token, a sign-in provider's account linking and an invitation's acceptance now act within the
  guardrails the parent tenant sets, re-checked on every use (a guardrail set after the token was created applies at
  once); `GET /scim/tokens` reports `creator_status: missing_permission` when a guardrail removes `auth.scim.manage`.
- Module `auth`: SCIM `PATCH` applies its operations outside the write transaction, matches entries in linear time and
  limits entries per request (`members` ≤ 1000, `emails` and other multi-valued attributes ≤ 100) and in the result
  (`members` ≤ 10 000, `emails` ≤ 100); beyond is `400 invalidValue`. A resource that keeps changing meanwhile answers
  `409`.
- Module `auth`: sign-in through OIDC refuses a `sub` longer than 255 or an email longer than 254 characters
  (`auth.oidc_token_invalid`, `reason` `subject_too_long` / `email_too_long`); a longer name is cut to 200 characters.
