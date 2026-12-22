- Sending mail is part of the stable Rust surface: `autoxide_kernel::mail` (`Mailer`, `Mail`, `MailPriority`,
  `MailTemplate`, `Rendered`, `DELIVERY_FAILED`), `autoxide_kernel::public_url::PublicUrl` and
  `autoxide_testkit::FakeMailer`; no `unstable` feature needed.
- `Mailer::send_in` queues a mail in the module's own write transaction: queued once by the commit, never after a
  rollback.
- Links in mail are part of the stable Rust surface: `autoxide_kernel::tenancy::{link_token, split_link_token,
  OptionalTenant, SiteLinks, TenantDirectory}`. `TenantDirectory::ensure_writable` tells whether the tenant found from
  a token accepts writes.
