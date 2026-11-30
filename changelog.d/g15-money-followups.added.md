- Module `webhooks`: deliveries sent from a sandbox carry the header `Autoxide-Sandbox: true`, so receivers can
  tell test data (such as simulated payments) from real data.
- Kernel: `autoxide_kernel::config::parse_bool` reads a `true` / `false` setting with `ConfigReader::get_with`, and
  `Webhook::optional_header` documents a header only some outgoing requests carry.
