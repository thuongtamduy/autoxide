- Module tiers for 1.0: `catalog`, `inventory`, `promotions`, `shipping`, `orders`, `customers`, `tax`, `ledger` and
  `invoices` move from official to experimental (no real users yet; tax, ledger and invoice rules still wait for a
  legal review). Their operations carry `"x-stability": "experimental"` in the OpenAPI document and their MCP tools
  `stability: experimental`.
- `plans` works without `invoices` and `ledger`: billing periods get no invoice, paying one online answers
  `503 plans.invoicing_unavailable` with how to turn the modules on, and the server logs a warning at startup.
