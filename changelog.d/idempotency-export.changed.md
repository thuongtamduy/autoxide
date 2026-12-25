- Module `idempotency`: the data export of a tenant no longer holds the stored answers of requests sent with an
  `Idempotency-Key` (kept one day). They repeat data that is exported from the tables it belongs to.
