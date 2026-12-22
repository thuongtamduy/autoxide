- Rust modules: `unstable::mail`, `unstable::public_url` and `unstable::tenancy::{link_token, split_link_token,
  OptionalTenant, SiteLinks, TenantDirectory}` moved to `autoxide_kernel::{mail, public_url, tenancy}`; the old paths are
  gone. A type that implements `Mailer` must implement `send_in`. `Mail::{html, reply_to, dedupe_key}` take
  `impl Into<String>`.
