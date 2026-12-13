- Module `auth`: a SCIM token, a sign-in provider's account linking and an invitation's acceptance now act within the
  guardrails the parent tenant sets, re-checked on every use (a guardrail set after the token was created applies
  from the next request; other servers see it within 30 seconds); `GET /scim/tokens` reports
  `creator_status: missing_permission` when a guardrail removes `auth.scim.manage`.
- Module `auth`: SCIM `PATCH` checks its body before reading the resource, applies its operations outside the write
  transaction (the last of three tries under the lock, so concurrent writes never fail it), matches entries in linear
  time and limits entries per request (`members` ≤ 1000, `emails` and other list values ≤ 100) and in the result
  (`members` ≤ 10 000, `emails` ≤ 100), and the work of many small operations on a large group; beyond is
  `400 invalidValue`.
- Module `auth`: in a guardrailed tenant, a permission the guardrail cuts from a person counts as theirs, when
  checking who may give, delegate or edit a role or act on another account, only if their own lasting roles hold it:
  an administrator can again manage other administrators (session or SCIM token), while someone whose role holds
  everything inside a narrow guardrail cannot act on administrators nor give permissions outside the guardrail (a
  delegation counted those as held).
