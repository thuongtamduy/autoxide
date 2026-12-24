- Approval requests of AI agents: what a command contains is exported and erased for the people it names - by email
  address, phone number or record id through the `privacy` module, and by account id for a user (`approval_requests_about`
  in their export, cleared when their account is deleted). A command that has not run then expires; the record of the
  decision stays. An email address or phone number in the path no longer appears in `summary`, and the reason of a
  rejection is cleared 30 days after the request expired.
- Kernel: `tenancy::SettingGuard` (stable; was `unstable::tenancy::SettingGuard`) checks a new value of a setting against
  the tenant's data, for settings per tenant and per unit. Contribute it with `context.contribute::<dyn SettingGuard>`;
  it names its settings, receives a `ProposedSetting`, and runs for at most 2 seconds.
