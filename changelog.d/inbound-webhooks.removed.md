- **Breaking (Rust):** from `autoxide_kernel::unstable::provider`: `WebhookEndpoint`, `WebhookAck`, `WebhookReply`, and
  `ProviderAccounts::register_webhook`, `webhook_url`, `webhook_token`, `resolve_webhook`. Use `autoxide_kernel::inbound`:
  addresses already pasted at a provider keep working when the path stays the same. `hmac_sha256`, `hex` and
  `constant_time_eq` moved to `autoxide_kernel::secret`. The error code `provider.webhook_unknown` is now
  `inbound.webhook_unknown`.
