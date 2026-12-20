- Module `notifications`: the recipient key kept in the send log for a raw email address or phone number
  (`recipient_key`, also in the tenant data export) is now an HMAC under a per-tenant key instead of a plain SHA-256,
  so a reader can no longer hash a guessed address to learn whether that person was sent a notification. The upgrade
  replaces the plain hashes of rows written earlier with `purged:<id>`, so an old event redelivered after the upgrade
  to a raw address may send once more.
