- Kernel: `http::RawBody` gives a handler the raw request body (for signed webhooks);
  `provider::WebhookReply` answers a webhook with the provider's own acknowledgement or the standard envelope;
  `unstable::payment::verify_payment_webhook` / `verify_bank_feed_webhook` verify a webhook from the kernel's
  `Headers` through the connector's `verify_webhook`, so connectors that implement only the old method keep
  working. The test kit's fake payment gateway and bank feed now implement `verify_signed`.
