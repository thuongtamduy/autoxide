- Module `idempotency`: its stored responses now appear in the personal data retention register
  (`idempotency.records`, one day), and `idempotency_requests_total{outcome}` and
  `idempotency_records_removed_total` count replays, conflicts and cleanup.
