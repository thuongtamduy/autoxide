- Module `orders`: the one-time codes texted to guests (`POST /api/v1/orders/public/orders/lookup` and
  `POST /api/v1/orders/public/orders/{id}/address/otp`) now spend from the shared one-time-code SMS budget, like
  sign-in and guest booking codes: at most `AUTOXIDE_SMS_CODES_PER_NETWORK_PER_HOUR` codes per hour to one network
  (an IPv6 /48 or an IPv4 /24) and the per-tenant ceilings `AUTOXIDE_SMS_CODES_PER_TENANT_PER_HOUR` /
  `_PER_DAY` (guest codes of bookings and orders share one ceiling). Over the budget the answer is 429 with code
  `orders.too_many_codes` and `Retry-After`; no SMS is sent.
