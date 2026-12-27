- `autoxide_kernel::inbound` (stable): a module receives webhooks of its tenants' providers without writing a route. It
  declares an `InboundWebhook` with `StartContext::inbound_webhook` and an `InboundReceiver` that checks the signature and
  stores the notification. The kernel gives every tenant its address, limits body size and rate, stores each notification
  once even when it is sent again (remembered 30 days, with the answer the module chose), and keeps the address working
  through splits and merges. Metric `kernel_inbound_webhooks_total`.
- `autoxide_kernel::secret::{hmac_sha256, hex, constant_time_eq}` (stable): what a module needs to check a signature.
