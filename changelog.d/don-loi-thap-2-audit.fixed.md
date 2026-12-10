- Audit: when an account deletion entry is removed by the retention job, a signed proof of the deletion is kept
  (`audit_forgotten`), so an event about that account arriving much later is still recorded without its personal
  data, and the erased entries after it still verify. The retention job no longer waits behind an account
  deletion entry, and it reloads the chain keys when they were rotated between two batches instead of failing.
- Audit: an entry of an event carrying personal data now also hides the rest of its payload in `details` (only
  `access` stays) from a reader without the event's personal-data permission, like `before` and `after`.
