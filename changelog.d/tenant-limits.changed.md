- Limits per tenant are set directly: default levels with `PUT /api/v1/kernel/limits`, a tenant's own with
  `PUT /api/v1/kernel/tenants/{id}/limits` (both take `If-Match`; an AI agent's call waits for a person's approval), a
  tenant's own usage with `GET /api/v1/kernel/usage`; MCP tools `kernel.get_default_limits`, `kernel.set_default_limits`,
  `kernel.get_tenant_limits`, `kernel.set_tenant_limits`, `kernel.get_my_usage`; permissions `kernel.limits.read`,
  `kernel.limits.manage`; event `kernel.limits_changed`. Every limit but `kernel.sandboxes` is kept and enforced as before. Guide:
  `docs/guides/limits.md`.
- The metrics of the usage ledger are named `kernel_usage_drift_total` and `kernel_usage_reconciled_total`;
  `entitlement_denials_total` counts limits only.
- **Breaking (Rust):** a module no longer asks whether it, or another module, is on for a tenant. Replace
  `Later::for_tenant(&tenant).await?` with `Later::get()?`, and `LaterContributions::for_tenant(&tenant)` with
  `LaterContributions::all()?`; drop `TenantDirectory::module_enabled`; `Contents::kinds_for(tenant)` is `Contents::kinds()`;
  `TenantDirectory::ensure_writable` is no longer `async`.
- **Breaking (Rust):** gone from the module contract: `Manifest::always_enabled`, `Manifest::features`, `NavItem::feature`,
  `Subscription::allowed_while_read_only`, `JobRegistration::{allowed_while_read_only, allowed_outside_plan}` (jobs and events
  are not held back by a read-only tenant), `Worker::blocked_delay`, and `Feature`, `TenantAccess`,
  `EntitlementsHandle::require_feature` of `unstable::entitlement`. `TenantEntitlements` holds limit levels only
  (`TenantEntitlements::default().set_limit(key, level)`), so a billing module that publishes `dyn Entitlements` answers limits
  and turns its own features off itself.
- **Breaking (Rust):** test kit: `FakePlans` and `TestAppBuilder::plans` are gone; `TestApp::set_read_only(slug, true)` makes a
  tenant read-only.
