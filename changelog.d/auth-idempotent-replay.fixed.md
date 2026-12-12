- Module `auth`: sending a request again with the same `Idempotency-Key` returns the first answer for endpoints that do
  not return a secret (roles, memberships, users, guardrails, sessions, end users, delegations, support, SCIM
  provisioning) instead of 409 `idempotency_result_not_kept`. Endpoints that return a token, key or code shown once
  keep `Cache-Control: no-store` and the 409.
