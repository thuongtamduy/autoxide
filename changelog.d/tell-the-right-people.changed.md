- The notice that the server turned a webhook endpoint off goes to the holders of `webhooks.manage` at the endpoint's
  unit instead of every admin (every admin when nobody holds it).
- An AI agent that deletes a webhook endpoint, a template draft or a published template must send `If-Match`: the person
  approves the version the agent saw.
- `POST /notifications/messages/{id}/retry` answers `409 notifications.message_expired` once the values of the message were
  removed by the retention period.
