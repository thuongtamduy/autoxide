//! The caller's tenant (`GET /api/v1/kernel/tenant`, tool `kernel.current_tenant`).
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{TenancyMode, TenantAdmin, TenantContext};

/// The tenant of the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct CurrentTenant {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub status: String,
    /// Read-only: data can be read but changes are refused with `403 tenant_read_only`, except what a person may do at
    /// any time (withdraw consent, refuse mail, have their data deleted).
    /// Always present.
    #[serde(default)]
    #[schema(required = true)]
    pub read_only: bool,
    /// `single` (one tenant) or `multi` (many tenants on one installation).
    #[schema(example = "single")]
    pub mode: String,
    /// Whether this is the platform tenant (the operator's own).
    pub platform: bool,
}

impl TenantAdmin {
    /// The caller's tenant.
    pub fn current(&self, tenant: &TenantContext) -> CurrentTenant {
        CurrentTenant {
            id: tenant.id().as_uuid(),
            slug: tenant.slug().to_owned(),
            name: tenant.name().to_owned(),
            status: tenant.status().as_str().to_owned(),
            read_only: tenant.read_only(),
            mode: match self.registry().mode() {
                TenancyMode::Single => "single",
                TenancyMode::Multi => "multi",
            }
            .to_owned(),
            platform: tenant.is_platform(),
        }
    }
}
