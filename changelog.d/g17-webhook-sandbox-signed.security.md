- Module `webhooks`: the signed body carries `sandbox` (`true` for events from a sandbox), so a receiver can trust
  that test data is test data; the `Autoxide-Sandbox` header stays for convenience but is not signed.
