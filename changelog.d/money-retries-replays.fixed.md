- Module `bookings`: cancelling a booking that is already cancelled (a retry after a lost answer) returns the booking
  as it is (200) instead of 409 `bookings.invalid_status`; nothing more is refunded.
- Module `ledger`: simulating the same result again for a sandbox payment (same `outcome` and `amount`) returns the
  payment as it is now instead of 409; another result still answers 409 `ledger.payment_already_simulated`.
