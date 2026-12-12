- Notification kinds can require consent to a `privacy` purpose (`NotificationKind::requires_consent`, shown as
  `consent_purpose` in `GET /api/v1/notifications/kinds`). Without a consent that counts when each message is sent —
  never given, withdrawn after the message was queued, a raw address, or no `privacy` module — every channel is skipped
  with the new reason `no_consent`.
