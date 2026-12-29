- **A tenant that was merged into another** has status `abandoned` instead of `merged`: it still serves nobody, cannot be resumed, and can only be
  erased. Its rows are with the tenant that received them.
- **Addresses that led to the receiving tenant of a merge, or to the new tenant of a split, no longer do.** This concerns links in mails already sent
  (unsubscribe, consent), file and share links, and webhook addresses made for the tenant the data left. Copy the webhook addresses
  of the tenant that has the data (`GET /api/v1/kernel/connections/webhooks`) into the provider's settings before you upgrade.
- **Files after a merge.** A record that shows a private file it only borrowed from another record stops showing it. Someone who may see the
  file attaches it again.
