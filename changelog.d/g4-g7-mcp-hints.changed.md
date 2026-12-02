- MCP: tools of `orders`, `ledger`, `automations`, `bookings`, `conversations` and `plans` now say whether a retry
  with the same arguments is safe (`idempotentHint`) and whether they reach a payment partner or a customer
  (`openWorldHint`), e.g. `ledger.create_payout`, `orders.refund_order`, `conversations.reply`.
- MCP: `orders.request_shipment` declares its result (`outputSchema`), the same shape as REST.
- Jobs and events of `orders`, `ledger`, `automations`, `bookings` and `conversations` carry the
  `traceparent` of the request that queued them, like the other modules.
