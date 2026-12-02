- Module `auth`: `POST /api/v1/auth/register`, which answered `409 auth.email_taken` when the email already had an
  account, is gone. Use `POST /api/v1/auth/registrations`: same body, always `202` with the same answer for a valid
  request, so it never reveals who is registered.
- Kernel, for connector authors: `PaymentGateway::verify_webhook` and `BankFeed::verify_webhook` (which took
  `axum::http::HeaderMap`) are gone, together with `unstable::payment::verify_payment_webhook` and
  `verify_bank_feed_webhook`. `verify_signed(tenant, &Headers, body)` is now required and is what the ledger calls.
- Kernel, for module authors: `RelocateTable::copy` and `RelocateTable::clean` (which took the database library's
  transaction) are gone; `copy_into` and `clean_from`, which take `db::AllTenantsTx`, are now required.
