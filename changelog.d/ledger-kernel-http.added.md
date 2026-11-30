- Kernel: `http::RawBody` gives a handler the raw request body (for signed webhooks), and
  `provider::WebhookReply` answers a webhook with the provider's own acknowledgement or the standard envelope.
  The test kit's fake payment gateway and bank feed now implement `verify_signed`.
