- Feature flags per tenant: a module declares a flag in `Manifest::flags` (`<module>.<name>`, a description, a
  default) and asks `FeatureFlags::enabled` (`autoxide_kernel::unstable::flags`). A tenant's override wins, then a
  platform-wide rollout percentage by a stable hash of the user, then the default; answers come from a short cache.
  Managed at `/api/v1/kernel/flags` (`kernel.flags.read` to list, `kernel.flags.manage` for your own tenant, `kernel.flags.rollout` for platform
  staff) and the matching MCP tools; every change is an audited event. A client reads its own flags at
  `GET /api/v1/me/feature-flags`. Guide: `docs/guides/feature-flags.md`.
- Module `notes`: the experimental endpoint `GET /api/v1/notes/{id}/stats`, behind the feature flag `notes.stats`, as
  an example for module authors.
