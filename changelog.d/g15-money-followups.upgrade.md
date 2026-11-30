- `PATCH /api/v1/invoices/documents/{id}` can now answer `412 precondition_failed` when the draft changed while
  the request ran (or since the `ETag` sent in `If-Match`): get the document again and resend the change.
  `POST /api/v1/ledger/payments/{id}/simulate` answers `409` to the losing one of two concurrent requests, and
  `422` to `outcome: failed` with an `amount`.
