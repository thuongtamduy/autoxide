- Module `orders`: cancelling a paid order now records its refunds in the same transaction as the cancellation, so a
  temporary payment partner error (409 / 429 / 5xx) no longer leaves a cancelled order unrefunded. Calling cancel again
  sends the pending refunds again, and the new schedule `orders.resend_refunds` (every 5 minutes) resends refunds
  left `pending` for over 5 minutes, with the same key at the partner: never refunded twice. The part a buyer's late
  cancellation keeps of an advance payment is fixed at cancel time. The same holds for cancelled pre-order lines.
