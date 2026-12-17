- Module `notifications`: the send log (`GET /notifications/messages`, `GET /notifications/messages/{id}`, the
  retry endpoint and the `notifications.list_messages` tool) never shows the address of a mail of module `privacy`
  (`notifications.privacy_outcome_*`, `notifications.privacy_request_link`, `notifications.privacy_request_token`,
  `notifications.privacy_contact_confirm*`) sent to a person without an account or to a guardian; it used to be
  readable with `notifications.messages.read`. Their address and parameters (which may carry a token) are blanked two
  days after sending instead of after the log's retention time.
