//! Tables of the kernel's default entitlements provider (control plane, built by the kernel's `m0001`):
//! the plans, which plan each tenant is on, and the usage ledger (in-use amounts, holds, metered records).

use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A row of `kernel_plans`: one plan, what it grants written as JSON text (portable across both databases).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_plans", scope = global)]
pub(crate) struct PlanRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Stable code (`basic`, `pro`), unique.
    pub code: String,
    pub name: String,
    /// The plan of every tenant that has none assigned; at most one plan carries it.
    pub is_default: bool,
    /// JSON array of module names; `["*"]` = every module.
    pub modules: String,
    /// JSON array of feature keys; `["*"]` = every feature.
    pub features: String,
    /// JSON object limit key -> maximum (`null` = unlimited).
    pub limits: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A row of `kernel_tenant_plans`: the plan assigned to one tenant, with its own limit overrides.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenant_plans", scope = tenant)]
pub(crate) struct TenantPlanRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// One row per tenant (unique).
    pub tenant_id: TenantKey,
    pub plan_id: Uuid,
    /// JSON object limit key -> maximum (`null` = unlimited) replacing the plan's level for this tenant.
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
