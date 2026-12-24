- The notice that the server turned a webhook endpoint off goes to the holders of `webhooks.manage` at the endpoint's
  unit instead of every admin (every admin when nobody holds it).
- `POST /notifications/messages/{id}/retry` answers `409 notifications.message_expired` once the values of the message were
  removed by the retention period.
