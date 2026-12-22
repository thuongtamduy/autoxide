- `Routes::allowed_while_read_only` also lets a route write while the tenant's plan is read-only (a suspended
  subscription), not only when an operator made the tenant read-only; a repeated `Idempotency-Key` on such a route is
  replayed, not run again.
- Module `notifications`: the one-click unsubscribe link works while the tenant is read-only.
- Module `privacy`: withdrawing consent and sending a request about one's own data work while the tenant is read-only;
  giving consent is still refused (`403 tenant_read_only`).
