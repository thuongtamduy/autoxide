- Kernel: the provider HTTP client for tenant-chosen addresses (`provider::Target::TenantChosen`) now checks
  the address each connection actually reached (`net::PublicPeer`), so a private IP written directly in the
  URL (`127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`, `169.254.169.254`, decimal or octal forms) is refused
  before any request byte is sent, not only when the setting is saved.
