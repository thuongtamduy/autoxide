//! Tables of the kernel's default provider of limits (control plane): the levels, and the usage ledger (in-use amounts,
//! holds, metered records).

use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A row of `kernel_tenant_limits`: a tenant's own limit levels; the platform tenant's row: the default levels.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenant_limits", scope = tenant)]
pub(crate) struct TenantLimitsRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// One row per tenant (unique).
    pub tenant_id: TenantKey,
    /// JSON object limit key -> maximum (`null` = unlimited), written as text (portable across both databases).
    pub limits: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A row of `kernel_usage`: how much of a limit a tenant uses (a `count` / `amount` limit has period
/// [`NO_PERIOD`](super::ledger::NO_PERIOD); a `metered` one the first day of its month).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_usage", scope = tenant)]
pub(crate) struct UsageRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub limit_key: String,
    pub period_start: String,
    pub used: i64,
    pub updated_at: Timestamp,
}

/// A row of `kernel_usage_holds`: a slot reserved before a module's write (`held`), made permanent
/// (`confirmed`) or given back (`released`).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_usage_holds", scope = tenant)]
pub(crate) struct HoldRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub limit_key: String,
    pub reference: String,
    pub amount: i64,
    pub status: String,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A row of `kernel_usage_records`: one recorded usage of a `metered` limit; the unique `reference` makes a
/// repeated record count once.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_usage_records", scope = tenant)]
pub(crate) struct UsageRecordRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub limit_key: String,
    pub period_start: String,
    pub quantity: i64,
    pub reference: String,
    pub recorded_at: Timestamp,
}
