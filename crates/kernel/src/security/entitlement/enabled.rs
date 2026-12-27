//! The modules of a tenant's plan, read once to be asked about several modules.

use std::sync::Arc;

use super::{EntitlementCatalog, EntitlementsHandle, TenantEntitlements};
use crate::error::Error;
use crate::tenancy::TenantId;

/// The modules one tenant may use ([`EntitlementsHandle::enabled_modules`]).
pub(crate) struct EnabledModules {
    catalog: EntitlementCatalog,
    plan: Arc<TenantEntitlements>,
}

impl EnabledModules {
    /// Whether the tenant may use `module` (`always_enabled` modules: always).
    pub(crate) fn includes(&self, module: &str) -> bool {
        self.catalog.is_always_enabled(module) || self.plan.has_module(module)
    }
}

impl EntitlementsHandle {
    /// The modules tenant `tenant` may use, read once to be asked about several modules.
    pub(crate) async fn enabled_modules(&self, tenant: TenantId) -> Result<EnabledModules, Error> {
        Ok(EnabledModules { catalog: self.catalog.clone(), plan: self.snapshot(tenant).await? })
    }
}
