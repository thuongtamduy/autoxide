//! `kernel_tenants` seen from the sandbox side, as a record of the `db` layer: the shared columns plus the four
//! sandbox columns (`m0037_tenant_sandbox`). The table's other columns (`data_residency`) are NULL for a sandbox,
//! so they need no field here.

use uuid::Uuid;

use crate::time::Timestamp;

/// A tenant row, with its sandbox columns (control plane).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenants", scope = global)]
pub(crate) struct SandboxRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub parent_id: Option<Uuid>,
    pub placement_id: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub read_only: bool,
    /// `production` / `sandbox`.
    pub kind: String,
    /// The sandbox's source tenant; no foreign key.
    pub sandbox_of: Option<Uuid>,
    pub sandbox_expires_at: Option<Timestamp>,
    /// JSON `SandboxOptions` (`products`, `role_id`).
    pub sandbox_options: Option<String>,
}
