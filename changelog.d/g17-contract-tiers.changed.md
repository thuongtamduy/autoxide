- Module `compliance`: `compliance::api` no longer re-exports `ModerationPolicy`; use
  `autoxide_kernel::unstable::moderation::ModerationPolicy` (feature `unstable`).
- Module `content`: `SiteExtension::site` takes a `content::api::SiteRequest` (tenant, website node and its
  ancestors, locale) instead of the kernel's experimental `BlockRequest`.
- Kernel: `http::Extras::sync` (and the `sync` field, now private) exists only with the `unstable` feature, since
  `SyncResource` is experimental.
