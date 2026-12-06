- Module `ledger`: refunding a payment that no partner can refund (a VietQR transfer) checks the request first — the
  payment must be collected and the amount must fit in what is left after earlier refunds and the hand refunds still
  open — instead of opening a "refund by hand" item for any amount; resolving such an item with `refunded_outside`
  counts the amount as refunded.
- Module `ledger`: a floor on an account only stops its balance from going down below it; an account opened with a
  floor above zero takes deposits smaller than the floor.
- Module `ledger`: an account that still has a balance cannot be closed (409 `ledger.account_not_empty`).
