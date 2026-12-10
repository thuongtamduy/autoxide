- Module `idempotency`: claiming an `Idempotency-Key`, saving its result and releasing it no longer take one write
  transaction each: concurrent requests of a tenant share one transaction (group commit), so keyed writes under load
  wait for the database writer far less often. A key claimed for a client that disconnected before the answer is
  released at once instead of staying locked until it expires.
