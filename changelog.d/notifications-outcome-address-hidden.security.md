- Module `notifications`: the send log (`GET /notifications/messages`, `GET /notifications/messages/{id}`, the
  retry endpoint and the `notifications.list_messages` tool) never shows the address of a data-request outcome
  (`privacy.request_*`) sent to a person without an account or to a guardian; it used to be readable with
  `notifications.messages.read` until the cleanup job blanked it two days later.
