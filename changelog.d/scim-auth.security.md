- Module `auth`: a SCIM token, a sign-in provider's account linking and an invitation's acceptance now act within the
  guardrails the parent tenant sets, re-checked on every use (a guardrail set after the token was created applies
  from the next request; other servers see it within 30 seconds); `GET /scim/tokens` reports `creator_status: missing_permission` when a guardrail removes `auth.scim.manage`.
- Module `auth`: SCIM `PATCH` checks its body before reading the resource, applies its operations outside the write
  transaction (the last of three tries under the lock, so concurrent writes never fail it), matches entries in linear
  time and limits entries per request (`members` ≤ 1000, `emails` and other list values ≤ 100) and in the result
  (`members` ≤ 10 000, `emails` ≤ 100), and the work of many small operations on a large group; beyond is
  `400 invalidValue`.
- Module `auth`: a person whose roles hold permissions outside the tenant's guardrail, or an administrator, can again
  be given or taken roles, disabled, deleted or have their email changed by an administrator of a guardrailed tenant
  (session or SCIM token): permissions outside the guardrail count as held, since nobody in the tenant can use them.
- Module `auth`: sign-in through OIDC refuses a `sub` longer than 255 or an email longer than 254 bytes
  (`auth.oidc_token_invalid`, `reason` `subject_too_long` / `email_too_long`); a longer name is cut to 200 characters.
