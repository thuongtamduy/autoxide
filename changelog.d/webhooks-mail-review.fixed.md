- Module `webhooks`: a delivery whose job gave up before recording a result (a secret that cannot be opened,
  a database error, a worker that stopped) is marked `failed` instead of staying `pending` forever, so it can
  be redelivered and is cleaned up after 30 days.
- Module `webhooks`: retries now span about two hours as documented (13 attempts); with 12 they stopped
  after about 68 minutes. Old deliveries are removed in small batches, not in one long write.
