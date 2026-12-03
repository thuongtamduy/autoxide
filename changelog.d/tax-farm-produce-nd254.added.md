- Module `tax`: pack `vn` version 6 adds category `vat.farm_produce_trade` (5%) and the dated rule
  `vat.not_declared`: from 2026-01-01, raw farm products resold by a VAT-credit enterprise to a buyer marked
  `enterprise` carry VAT "not declared, not paid" (Law 149/2025/QH15). Buyer kind `enterprise` joins `consumer` and
  `business`; tax components and totals have `not_declared`; the quote snapshot lists the rules applied.
- Modules `invoices`, `orders`, `einvoice_sepay`: invoice lines carry `vat_not_declared` (printed and exported as
  `KKKNT`, sent to SePay as tax rate `-1`, a separate row of the VAT summary); buyer kind `enterprise`;
  `GET /api/v1/orders/carts/{id}?buyer_kind=` prices a cart for a buyer kind, and checkout and
  `POST …/orders/{id}/invoice` take `invoice_request.kind` (`business` or `enterprise`), so the order total matches
  its invoice; a buyer's own `enterprise` claim changes the tax only when the unit setting `orders.enterprise_buyers`
  is on (default off).
