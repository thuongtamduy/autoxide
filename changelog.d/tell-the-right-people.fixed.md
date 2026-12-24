- The values and link of in-app and push messages are removed from the send log after
  `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS`, as for email and SMS.
- A platform notice reaches a tenant whose database failed for the moment, or that was under maintenance or being moved,
  once it serves again: that tenant is retried on its own for a few days.
- A message that waited in the send log past the retention period fails with `message_expired` instead of going out
  without its values.
- A provider reference longer than 200 characters no longer makes a delivery fail on PostgreSQL and be sent again.
- Turning a kind of notification off also stops the messages of that kind that still wait to be sent, digests included
  (security notices are always sent).
- An address suppressed for bounces that is then reported as spam or suppressed by an administrator keeps the
  stronger reason, and stays suppressed when the retention period ends or the account is deleted.
- Mail that waits for an account deleted in the meantime is not sent.
- Two changes to the same webhook endpoint at the same time can no longer combine the new address with the custom
  headers of the old one.
