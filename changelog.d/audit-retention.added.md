- Module `audit`: entries are kept `AUTOXIDE_AUDIT_RETENTION_MONTHS` months (default and minimum 12,
  as Vietnam's Decree 333/2026/ND-CP requires for system logs; a lower value stops startup). A daily
  job `audit.purge` removes older entries from the start of each tenant's hash chain and records, under
  the chain head's signature, where the removed part ended, so `GET /api/v1/audit/verification`,
  `autoxide doctor` and checkpoints keep checking the rest; the verification answers `removed_before`.
