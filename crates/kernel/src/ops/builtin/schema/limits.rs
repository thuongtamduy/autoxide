//! `m0014`: limit levels replace plans. Until then a tenant was put on a plan that chose its modules, features and limit
//! levels; from here every registered module is on for every tenant and only the levels stay.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::control::{drop_plan_tables, plan_tables};
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{DataStep, Index, Migration, Plan, Table, schema};
use crate::tenancy::DEFAULT_TENANT;
use crate::time::Timestamp;

/// Replaces `kernel_plans` and `kernel_tenant_plans` with `kernel_tenant_limits` (a tenant's own levels; the platform
/// tenant's row: the default levels). Refuses to run while a plan in use keeps a module or a feature from its tenants.
pub(crate) struct TenantLimits;

impl Migration for TenantLimits {
    fn name(&self) -> &'static str {
        "m0014_tenant_limits"
    }

    fn up(&self, plan: &mut Plan) {
        // Kiểm trước, cùng transaction với phần còn lại: từ chối thì database còn nguyên, bản cũ chạy tiếp được.
        plan.data(RefuseWithheld);
        plan.create_table(
            Table::new("kernel_tenant_limits")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::text("limits"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_tenant_limits_tenant_unique")
                .on("kernel_tenant_limits", ["tenant_id"]),
        );
        plan.data(PlansToLevels);
        drop_plan_tables(plan);
    }

    fn down(&self, plan: &mut Plan) {
        plan_tables(plan);
        plan.data(LevelsToPlan);
        plan.drop_table("kernel_tenant_limits");
    }
}

type Levels = BTreeMap<String, Option<i64>>;

/// A plan as it was stored.
struct OldPlan {
    id: Uuid,
    code: String,
    is_default: bool,
    /// Every module and every feature (`*` in both lists).
    everything: bool,
    limits: Levels,
}

/// The plans and the tenants on them.
struct OldPlans {
    plans: Vec<OldPlan>,
    /// Tenant -> the plan it was assigned and its own levels.
    assigned: BTreeMap<Uuid, (Uuid, Levels)>,
    /// The tenants that can still be served, without the platform tenant, each with the tenant it copies (a sandbox).
    served: Vec<(Uuid, Option<Uuid>)>,
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Error> {
    serde_json::from_str(text).map_err(|error| Error::internal(format!("stored plan: {error}")))
}

fn encode(levels: &Levels) -> Result<String, Error> {
    serde_json::to_string(levels)
        .map_err(|error| Error::internal(format!("limit levels to JSON: {error}")))
}

impl OldPlans {
    async fn read(db: &MigrationDb<'_>) -> Result<Self, Error> {
        let rows = db
            .sql("SELECT id, code, is_default, modules, features, limits FROM kernel_plans ORDER BY code")
            .all::<(Uuid, String, bool, String, String, String)>()
            .await?;
        let mut plans = Vec::with_capacity(rows.len());
        for (id, code, is_default, modules, features, limits) in rows {
            let every = |names: Vec<String>| names.iter().any(|name| name == "*");
            plans.push(OldPlan {
                id,
                code,
                is_default,
                everything: every(parse(&modules)?) && every(parse(&features)?),
                limits: parse(&limits)?,
            });
        }
        // Khách đã xoá, đã gộp hay dựng dở bị bỏ không bao giờ phục vụ lại: gói của họ không tính.
        let served = db
            .sql(
                "SELECT id, sandbox_of FROM kernel_tenants WHERE id <> :platform \
                 AND status NOT IN ('deleted', 'merged', 'abandoned')",
            )
            .bind("platform", DEFAULT_TENANT.as_uuid())
            .all::<(Uuid, Option<Uuid>)>()
            .await?;
        // tenant-scope: migration đổi gói của mọi khách sang hạn mức.
        let rows = db
            .sql("SELECT tenant_id, plan_id, limits FROM kernel_tenant_plans")
            .all::<(Uuid, Uuid, String)>()
            .await?;
        let mut assigned = BTreeMap::new();
        for (tenant, plan, limits) in rows {
            assigned.insert(tenant, (plan, parse(&limits)?));
        }
        Ok(OldPlans { plans, assigned, served })
    }

    /// The plan `tenant` was assigned (`None`: no plan, or one that is gone — the default plan applied).
    fn assigned(&self, tenant: Uuid) -> Option<(&OldPlan, &Levels)> {
        let (id, own) = self.assigned.get(&tenant)?;
        self.plans.iter().find(|plan| plan.id == *id).map(|plan| (plan, own))
    }

    /// The plan that applied to a served tenant: its own, that of the tenant it copies, else the default one.
    fn applied(&self, tenant: Uuid, sandbox_of: Option<Uuid>) -> Option<&OldPlan> {
        self.assigned(tenant)
            .or_else(|| self.assigned(sandbox_of?))
            .map(|(plan, _)| plan)
            .or_else(|| self.default())
    }

    fn default(&self) -> Option<&OldPlan> {
        self.plans.iter().find(|plan| plan.is_default)
    }
}

/// Stops the upgrade while a plan that applies to a tenant leaves out a module or a feature: after it every module and
/// feature is on for every tenant, which would run jobs, open pages and accept API keys the operator had switched off. The
/// operator decides, on the version still installed.
struct RefuseWithheld;

#[async_trait::async_trait]
impl DataStep for RefuseWithheld {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let old = OldPlans::read(db).await?;
        let withholding: BTreeSet<&str> = old
            .served
            .iter()
            .filter_map(|(tenant, sandbox_of)| old.applied(*tenant, *sandbox_of))
            .filter(|plan| !plan.everything)
            .map(|plan| plan.code.as_str())
            .collect();
        if withholding.is_empty() {
            return Ok(());
        }
        Err(Error::internal(format!(
            "the plans {} keep modules or features from tenants, and this version turns every module and feature on for \
             every tenant. Nothing was changed: go back to the previous version, suspend the tenants that must not get \
             them (or revoke their API keys and SCIM tokens), set `modules` and `features` of these plans to [\"*\"], then \
             upgrade again. See \"Limits per tenant instead of plans\" in the upgrade notes",
            withholding.into_iter().collect::<Vec<_>>().join(", ")
        )))
    }
}

/// Copies the levels: those of the default plan become the default ones; an assigned tenant keeps exactly the levels it
/// had.
struct PlansToLevels;

#[async_trait::async_trait]
impl DataStep for PlansToLevels {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let old = OldPlans::read(db).await?;
        let mut rows: Vec<(Uuid, Levels)> = Vec::new();
        let no_levels = Levels::new();
        let default = old.default();
        let default_levels = default.map_or(&no_levels, |plan| &plan.limits);
        rows.push((DEFAULT_TENANT.as_uuid(), default_levels.clone()));
        // Khách phục vụ được, và khách gốc của một sandbox còn sống (kể cả đã gộp): sandbox chưa có mức riêng theo mức của nó.
        let kept: BTreeSet<Uuid> = old
            .served
            .iter()
            .flat_map(|(tenant, sandbox_of)| std::iter::once(*tenant).chain(*sandbox_of))
            .filter(|tenant| *tenant != DEFAULT_TENANT.as_uuid())
            .collect();
        for tenant in kept {
            let Some((plan, overrides)) = old.assigned(tenant) else { continue };
            // Đang ở gói mặc định: chỉ mức riêng là của khách, phần còn lại đi theo mức mặc định. Gói khác thay HẲN gói mặc
            // định: khoá chỉ gói mặc định có thì ghi rõ "không giới hạn", không thì mức mặc định bắt đầu áp cho khách này.
            let mut own = Levels::new();
            if !plan.is_default {
                own.extend(default_levels.keys().map(|key| (key.clone(), None)));
                own.extend(plan.limits.clone());
            }
            own.extend(overrides.clone());
            rows.push((tenant, own));
        }
        let now = Timestamp::now();
        for (tenant, levels) in rows {
            if levels.is_empty() {
                continue;
            }
            // tenant-scope: migration ghi mức của từng khách.
            db.sql(
                "INSERT INTO kernel_tenant_limits (id, tenant_id, limits, created_at, updated_at) \
                 VALUES (:id, :owner, :limits, :now, :now)",
            )
            .bind("id", Uuid::now_v7())
            .bind("owner", tenant)
            .bind("limits", encode(&levels)?)
            .bind("now", now)
            .execute()
            .await?;
        }
        // Job bảo trì đổi tên (`kernel.usage_upkeep`): lượt tên cũ còn trong hàng đợi không ai chạy nữa, sẽ thành job lỗi.
        db.sql("DELETE FROM kernel_jobs WHERE kind = 'kernel.plan_upkeep'").execute().await?;
        Ok(())
    }
}

/// Rolling back: one plan with every module and feature carries the default levels, and each tenant with levels of its own
/// is put on it with them, so no limit is lifted.
struct LevelsToPlan;

#[async_trait::async_trait]
impl DataStep for LevelsToPlan {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: lùi migration, đổi mức của mọi khách về gói.
        let rows = db
            .sql("SELECT tenant_id, limits FROM kernel_tenant_limits")
            .all::<(Uuid, String)>()
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let platform = DEFAULT_TENANT.as_uuid();
        let default = rows.iter().find(|(tenant, _)| *tenant == platform);
        let plan = Uuid::now_v7();
        let now = Timestamp::now();
        db.sql(
            "INSERT INTO kernel_plans \
             (id, code, name, is_default, modules, features, limits, created_at, updated_at) \
             VALUES (:id, 'limits', 'Limits', :is_default, '[\"*\"]', '[\"*\"]', :limits, :now, :now)",
        )
        .bind("id", plan)
        .bind("is_default", default.is_some())
        .bind("limits", default.map_or_else(|| "{}".to_owned(), |(_, limits)| limits.clone()))
        .bind("now", now)
        .execute()
        .await?;
        for (tenant, limits) in rows.iter().filter(|(tenant, _)| *tenant != platform) {
            // tenant-scope: lùi migration, ghi lại gói của từng khách.
            db.sql(
                "INSERT INTO kernel_tenant_plans (id, tenant_id, plan_id, limits, created_at, updated_at) \
                 VALUES (:id, :owner, :plan, :limits, :now, :now)",
            )
            .bind("id", Uuid::now_v7())
            .bind("owner", *tenant)
            .bind("plan", plan)
            .bind("limits", limits.clone())
            .bind("now", now)
            .execute()
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
