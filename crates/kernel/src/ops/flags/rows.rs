//! Tables of feature flags, built by the kernel's `m0001`: the platform-wide state (control database, global) and
//! the tenant overrides (tenant level, in each tenant's database).

use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A row of `kernel_flags` (control database, one row per flag platform staff changed): the platform-wide
/// default and rollout percentage. A flag with no row uses its declared default.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_flags", scope = global)]
pub(crate) struct SystemFlagRow {
    #[record(primary_key)]
    pub key: String,
    /// Platform-wide default replacing the declared one; `None`: the declared default.
    pub enabled: Option<bool>,
    /// Share of users (0 to 100) the flag is on for; `None`: no percentage rollout.
    pub rollout_percent: Option<i16>,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// A row of `kernel_tenant_flags` (primary key: tenant and key): a tenant turned a flag on or off for itself.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenant_flags", scope = tenant)]
pub(crate) struct TenantFlagRow {
    pub tenant_id: TenantKey,
    pub key: String,
    pub enabled: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}
