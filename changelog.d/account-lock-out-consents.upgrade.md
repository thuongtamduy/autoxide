- **Accounts locked out just before the upgrade**: this release voids consents inside the lock-out, no longer when the event is
  delivered. An `auth.access_revoked` event with reason `locked_out` still waiting when the old servers stop voids nothing. Let
  the old release deliver its events before stopping it (they normally wait a few seconds), or void the consents of those
  accounts by hand: `privacy.consents.record` with `granted: false`.
