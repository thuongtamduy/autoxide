- Module `ledger`: entries and reversals posted by hand (REST `POST /ledger/entries`, `POST /ledger/entries/{id}/reverse`,
  MCP `ledger.post_entry`) now carry the source module `ledger.manual`, so their references never collide with the
  entries `ledger` writes itself.
- Module `ledger`: matching or accepting a reconciliation item by hand requires the money to be where the payment
  waits for it (the same bank account, or the same payment partner).
