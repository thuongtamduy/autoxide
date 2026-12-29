//! Statuses of tenants, the installation's mode, and the fixed IDs (default tenant, no tenant). Experimental tier: reached from outside the kernel at `crate::unstable::tenancy`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{TenantContext, TenantId, errors};
use crate::error::Error;

/// The default tenant, which is also the platform tenant. A fixed ID in valid UUIDv7 form: a module's
/// migration assigns old data to it without reading a table of `kernel` (a deliberate exception).
pub const DEFAULT_TENANT: TenantId =
    TenantId(Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0001));

/// "No tenant": only for database-wide jobs (cleanup schedules) in the `<m>_jobs` table. `NULL` is not used
/// because a unique index treats `NULL`s as different from each other.
pub const NO_TENANT: TenantId = TenantId(Uuid::nil());

/// Mode of the installation (`AUTOXIDE_TENANCY_MODE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TenancyMode {
    /// One tenant (the default tenant); reads no domain or header, runs no extra query.
    #[default]
    Single,
    /// Many tenants: the tenant is derived from the credential, header, domain.
    Multi,
}

/// Status of a tenant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TenantStatus {
    /// Being provisioned (initial data seeded); not serving yet.
    Provisioning,
    Active,
    /// Suspended: every route of the tenant returns `tenant_suspended`.
    Suspended,
    /// Deleted for good (data deleted, only a row left in the tenant registry): requests get
    /// `tenant_not_found`.
    Deleted,
    /// Set aside to be deleted for good (its provisioning never finished, or an earlier version moved its data to another
    /// tenant): requests get `tenant_suspended`; it can only be deleted (never reopened, never provisioned again).
    Abandoned,
}

impl TenantStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            TenantStatus::Provisioning => "provisioning",
            TenantStatus::Active => "active",
            TenantStatus::Suspended => "suspended",
            TenantStatus::Deleted => "deleted",
            TenantStatus::Abandoned => "abandoned",
        }
    }

    /// Status stored in the `status` column.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "provisioning" => Some(TenantStatus::Provisioning),
            "active" => Some(TenantStatus::Active),
            "suspended" => Some(TenantStatus::Suspended),
            "deleted" => Some(TenantStatus::Deleted),
            "abandoned" => Some(TenantStatus::Abandoned),
            _ => None,
        }
    }

    /// A status the tenant never leaves except to be deleted for good: `deleted` and `abandoned`. Such a
    /// tenant is never reopened, changed by hand, provisioned again or put on a plan.
    pub fn is_final(self) -> bool {
        matches!(self, TenantStatus::Deleted | TenantStatus::Abandoned)
    }
}

/// Checks whether `tenant` can be served: suspended → `tenant_suspended`; being
/// provisioned → `tenant_maintenance`.
pub fn ensure_serving(tenant: &TenantContext) -> Result<(), Error> {
    match tenant.status() {
        TenantStatus::Active => Ok(()),
        TenantStatus::Suspended | TenantStatus::Abandoned => Err(errors::tenant_suspended()),
        TenantStatus::Provisioning => Err(errors::tenant_maintenance(30)),
        TenantStatus::Deleted => Err(errors::tenant_not_found(&tenant.id().to_string())),
    }
}
