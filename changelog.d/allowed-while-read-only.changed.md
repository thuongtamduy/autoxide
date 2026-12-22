- `Routes::allowed_while_read_only` also lets a route write while the tenant's plan is read-only (a suspended
  subscription), not only when an operator made the tenant read-only; a repeated `Idempotency-Key` on such a route is
  replayed, not run again.
- While a tenant is read-only, a person's rights keep working: deleting one's own account (`auth`), the one-click
  unsubscribe link and turning notifications off (`notifications`), suppressing an address and recording complaints or
  bounces (`mail`), withdrawing consent, requests about personal data, handling them and erasing a subject (`privacy`).
  Giving consent, turning notifications on and staff deleting a user's account are still refused
  (`403 tenant_read_only`).
