- Module `shipping`: the public estimate (`GET /api/v1/shipping/public/estimate`, no sign-in) only accepts an
  `org_id` that is the product's unit or a unit below it (`shipping.variant_not_for_sale` otherwise), so it no
  longer shows the methods and prices of any unit of the tenant. Carrier fees it fetches are reused for ten
  minutes, and it may ask the carriers at most 20 times a minute per client address and 300 times a minute per
  tenant, counted in the tenant's database (past that the carrier method is listed under `unavailable` with
  `shipping.estimate_busy`, and the answer is not cached publicly): anyone could otherwise call the tenant's
  carrier quote API through it as often as the server's general rate limit allowed. Checkout quotes are not
  limited. `province_code` is at most 64 characters.
- Module `mail`: a tenant's own sender (`mail.connection.smtp.from`) is used only with its own SMTP server
  (`mail.connection.smtp.url`); through the operator's SMTP server mail goes out with the operator's sender
  (`AUTOXIDE_MAIL_FROM`). A tenant administrator could otherwise send mail from any address, including the
  operator's own domain, through the operator's server.
