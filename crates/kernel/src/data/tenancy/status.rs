//! Statuses and kinds of tenants and placements, the installation's mode, and the fixed IDs (default tenant, main
//! placement). Experimental tier: reached from outside the kernel at `crate::unstable::tenancy`.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{TenantContext, TenantId, errors};
use crate::error::Error;

/// The ID of a placement (a data location: one database).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlacementId(Uuid);

impl PlacementId {
    pub const fn from_uuid(id: Uuid) -> Self {
        PlacementId(id)
    }

    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for PlacementId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The default tenant, which is also the platform tenant. A fixed ID in valid UUIDv7 form: a module's
/// migration assigns old data to it without reading a table of `kernel` (a deliberate exception).
pub const DEFAULT_TENANT: TenantId =
    TenantId(Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0001));

/// "No tenant": only for database-wide jobs (cleanup schedules) in the `<m>_jobs` table. `NULL` is not used
/// because a unique index treats `NULL`s as different from each other.
pub const NO_TENANT: TenantId = TenantId(Uuid::nil());

/// Placement `main`: the control database (`DATABASE_URL`). The default tenant lives here.
pub const MAIN_PLACEMENT: PlacementId =
    PlacementId(Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0002));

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
    /// Being provisioned (database created, initial data seeded); not serving yet.
    Provisioning,
    Active,
    /// Suspended: every route of the tenant returns `tenant_suspended`.
    Suspended,
    /// Maintenance: every route of the tenant returns `tenant_maintenance`.
    Maintenance,
    /// Being moved to another database: treated like maintenance.
    Moving,
    /// Deleted for good (data deleted, only a row left in the tenant registry): requests get
    /// `tenant_not_found`.
    Deleted,
    /// Merged into another tenant: the data has moved to the receiving tenant; requests get
    /// `tenant_not_found`.
    Merged,
    /// Provisioning never finished and the tenant was set aside to be deleted for good: requests get
    /// `tenant_suspended`; it can only be deleted (never reopened, never provisioned again).
    Abandoned,
}

impl TenantStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            TenantStatus::Provisioning => "provisioning",
            TenantStatus::Active => "active",
            TenantStatus::Suspended => "suspended",
            TenantStatus::Maintenance => "maintenance",
            TenantStatus::Moving => "moving",
            TenantStatus::Deleted => "deleted",
            TenantStatus::Merged => "merged",
            TenantStatus::Abandoned => "abandoned",
        }
    }

    /// Status stored in the `status` column.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "provisioning" => Some(TenantStatus::Provisioning),
            "active" => Some(TenantStatus::Active),
            "suspended" => Some(TenantStatus::Suspended),
            "maintenance" => Some(TenantStatus::Maintenance),
            "moving" => Some(TenantStatus::Moving),
            "deleted" => Some(TenantStatus::Deleted),
            "merged" => Some(TenantStatus::Merged),
            "abandoned" => Some(TenantStatus::Abandoned),
            _ => None,
        }
    }
    /// A status the tenant never leaves except to be deleted for good: `deleted`, `merged` and `abandoned`. Such a
    /// tenant is never reopened, changed by hand, provisioned again or put on a plan.
    pub fn is_final(self) -> bool {
        matches!(self, TenantStatus::Deleted | TenantStatus::Merged | TenantStatus::Abandoned)
    }
}

/// Kind of placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PlacementKind {
    /// Many tenants share one database (told apart by `tenant_id`).
    Shared,
    /// A database dedicated to one tenant.
    Dedicated,
}

impl PlacementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PlacementKind::Shared => "shared",
            PlacementKind::Dedicated => "dedicated",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "shared" => Some(PlacementKind::Shared),
            "dedicated" => Some(PlacementKind::Dedicated),
            _ => None,
        }
    }
}

/// Checks whether `tenant` can be served: suspended → `tenant_suspended`; maintenance / being moved / being
/// provisioned, or a placement not fully migrated → `tenant_maintenance`.
pub fn ensure_serving(tenant: &TenantContext) -> Result<(), Error> {
    let suspended = matches!(tenant.status(), TenantStatus::Suspended | TenantStatus::Abandoned);
    if !tenant.schema_ready() && !suspended {
        return Err(errors::tenant_maintenance(30));
    }
    match tenant.status() {
        TenantStatus::Active => Ok(()),
        TenantStatus::Suspended | TenantStatus::Abandoned => Err(errors::tenant_suspended()),
        TenantStatus::Maintenance | TenantStatus::Moving | TenantStatus::Provisioning => {
            Err(errors::tenant_maintenance(30))
        }
        TenantStatus::Deleted | TenantStatus::Merged => {
            Err(errors::tenant_not_found(&tenant.id().to_string()))
        }
    }
}
