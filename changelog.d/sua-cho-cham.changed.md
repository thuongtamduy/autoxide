- Faster hot paths found by the 09/12/2026 measurements (results unchanged): `exists()` of the `db` layer stops at
  the first matching row (`SELECT 1 … LIMIT 1` instead of `COUNT(*)`); the `audit` recorder writes each event with
  one statement fewer and finds an earlier account deletion through a new index `(tenant_id, subject, action)`;
  `GET /api/v1/webhooks` finds each endpoint's latest delivery through a new index
  `(tenant_id, endpoint_id, created_at)` instead of reading the endpoints' whole delivery history; a page of a list of
  shareable records (own records OR records shared with the caller, `Principal::scope_on`) reads one page of each
  part through its index instead of reading and sorting every visible row; creating an organization unit reads
  `kernel_org_units` once less.
