- Module `notifications`: the personal data export no longer stops at the newest 1000 inbox items and 1000 sent
  messages; it holds every one.
- Module `mail`: `GET /api/v1/mail/bounces?suppressed=` reads through an index of its own instead of every bounce of the
  tenant.
