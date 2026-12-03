- Turned-off modules keep deleting data past its retention period (Personal Data Protection Law 91/2025/QH15): besides
  `forms` and `conversations`, now `analytics` (raw events and totals), `comments` (unpublished comments, IP traces),
  `newsletter` (unconfirmed subscribers), `notifications` (recipient addresses, inbox), `media` (expired trash, with the
  stored files), `customers` (recently viewed products), `orders` (expired carts), `mail` (bounce records),
  `webhooks` (delivery history), `automations` (run logs) and `compliance` (identity-provider callbacks, phone
  verification codes) run their retention jobs while off, on databases that have the module's tables. Cookie consent
  proofs of `compliance` are not deleted while it is off: their retention period is a legal rule the module reads.
