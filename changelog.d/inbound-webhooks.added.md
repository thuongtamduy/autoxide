- `autoxide_kernel::inbound` (stable): a module receives webhooks of its tenants' providers without writing a route. It
  declares an `InboundWebhook` with `StartContext::inbound_webhook` and an `InboundReceiver` that checks the signature and
  stores the notification. The kernel gives every tenant its address, limits body size and rate, stores each notification
  once even when it is sent again (remembered 30 days, with the answer the module chose), and keeps the address working
  through splits and merges: a notification never reaches another tenant than its own, and while nobody can accept it yet the
  provider is told to send again (`503 inbound.not_accepted`). Metric `kernel_inbound_webhooks_total`.
- The plan of a split names the partner accounts the new tenant has to set (warning `relocation_connections_left_out`).
- `autoxide_kernel::secret::{hmac_sha256, hex, constant_time_eq}` (stable): what a module needs to check a signature.
