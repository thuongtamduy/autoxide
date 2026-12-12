- Notification kinds can require consent to a `privacy` purpose (`NotificationKind::requires_consent`, shown as
  `consent_purpose` in `GET /api/v1/notifications/kinds`). Without a consent that counts when each message is sent —
  never given, withdrawn after the message was queued, a raw address, or no `privacy` module — every channel is skipped
  with the new reason `no_consent`.
- Module `notifications`: a kind that requires consent is not sent by email with `cc` or `bcc` copies, because a copy
  address has no account whose consent can be checked (`422 validation_failed`, field `cc` or `bcc`, code
  `consent_required`). A digest email asks again for the consent of every kind it summarises before each send and retry.
