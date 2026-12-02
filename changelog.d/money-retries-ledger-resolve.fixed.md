- Module `ledger`: resolving a reconciliation item with `match` / `accept_received` no longer leaves it stuck in
  `resolving` when the last step fails after the payment was recorded. Calling resolve again with the same action and
  payment finishes it (instead of answering as if done), and the new schedule `ledger.finish_resolving` (every 5 minutes)
  finishes items left `resolving` for over 5 minutes. The payment and its journal entry are recorded once.
