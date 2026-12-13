- Module `auth`: a SCIM token, a sign-in provider's account linking and an invitation's acceptance now act within the
  guardrails the parent tenant sets, re-checked on every use (a guardrail set after the token was created applies
  from the next request; other servers see it within 30 seconds); `GET /scim/tokens` reports `creator_status: missing_permission` when a guardrail removes `auth.scim.manage`.
- Module `auth`: SCIM `PATCH` checks its body before reading the resource, applies its operations outside the write
  transaction (the last of three tries under the lock, so concurrent writes never fail it), matches entries in linear
  time and limits entries per request (`members` ≤ 1000, `emails` and other list values ≤ 100) and in the result
  (`members` ≤ 10 000, `emails` ≤ 100), and the work of many small operations on a large group; beyond is
  `400 invalidValue`.
- Module `auth`: in a guardrailed tenant, an administrator (session or SCIM token) can again disable, delete, sign
  out, revoke the keys of, or take roles away from another administrator or a person whose roles hold permissions
  outside the guardrail: for only weakening such a person, permissions outside the guardrail count as held, since
  nobody in the tenant can use them. Handing over control of such an account (first password, email change, removing
  two-step sign-in, re-enabling, view-as, SCIM or OIDC taking it over) and giving or widening a role still need every
  permission involved, so nobody in the tenant gives a permission outside the guardrail (or the `admin` role).
- Module `auth`: sign-in through OIDC refuses a `sub` longer than 255 or an email longer than 254 bytes
  (`auth.oidc_token_invalid`, `reason` `subject_too_long` / `email_too_long`); a longer name is cut to 200 characters.
