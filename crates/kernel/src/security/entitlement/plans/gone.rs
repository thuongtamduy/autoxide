//! Tenants that are gone (`deleted`, `merged` into another tenant, or `abandoned`: set aside to be deleted, never
//! serving again): their assignment and usage ledger are taken away, as erasing a tenant does in its own
//! transaction. A merge leaves the rows behind (the tenant row stays as a tombstone); without this, the merged tenant
//! would keep a plan "in use" forever (the plan could not be deleted), and the upkeep would keep reconciling and
//! listing a tenant that no longer serves.
//!
//! Run by the upkeep job (every gone tenant still holding rows) and before a plan is deleted (gone tenants on that
//! plan), so a merge never blocks deleting the plan it was on.
//!
//! A gone tenant that still has a live sandbox keeps its rows until the sandbox is removed: the sandbox takes the
//! entitlements of the tenant it copies, and forgetting them would leave the sandbox unlimited. The status is read
//! again under the plans lock before deleting: a tenant reopened meanwhile keeps everything.

use std::collections::BTreeSet;

use uuid::Uuid;

use super::PlanService;
use super::ledger::UPKEEP;
use super::rows::{HoldRow, TenantPlanRow, UsageRecordRow, UsageRow};
use crate::db::{Queries as _, TenantKey};
use crate::error::Error;
use crate::tenancy::admin::TenantRow;
use crate::tenancy::sandbox::entity::SandboxRow;
use crate::tenancy::{TenantId, TenantStatus};

/// Statuses of a tenant that no longer serves and whose plan rows go away (the final statuses,
/// [`TenantStatus::is_final`]).
const GONE: [TenantStatus; 3] =
    [TenantStatus::Deleted, TenantStatus::Merged, TenantStatus::Abandoned];

/// Statuses of a sandbox that still exists (it may serve again).
const LIVE: [TenantStatus; 5] = [
    TenantStatus::Provisioning,
    TenantStatus::Active,
    TenantStatus::Suspended,
    TenantStatus::Maintenance,
    TenantStatus::Moving,
];

impl PlanService {
    /// Takes away the assignment and the usage ledger of every gone tenant that still has them (only the gone
    /// tenants on `plan` when given); returns how many tenants.
    pub(super) async fn forget_gone(&self, plan: Option<Uuid>) -> Result<usize, Error> {
        let plane = self.plane();
        let every = plane.sweep_all_tenants(&UPKEEP)?;
        let mut holders: BTreeSet<TenantId> = BTreeSet::new();
        let latest = every.read_latest();
        let mut assigned = latest.find::<TenantPlanRow>();
        if let Some(plan) = plan {
            assigned = assigned.filter(TenantPlanRow::PLAN_ID.eq(plan));
        }
        for (tenant,) in assigned.select((TenantPlanRow::TENANT_ID,)).all().await? {
            holders.insert(TenantId::from_uuid(tenant.as_uuid()));
        }
        if plan.is_none() {
            let ledger = latest
                .find::<UsageRow>()
                .select((UsageRow::TENANT_ID,))
                .group_by(UsageRow::TENANT_ID)
                .all()
                .await?;
            holders
                .extend(ledger.into_iter().map(|(tenant,)| TenantId::from_uuid(tenant.as_uuid())));
        }
        let holders: Vec<TenantId> = holders.into_iter().collect();
        let mut gone: Vec<TenantId> = Vec::new();
        for chunk in holders.chunks(super::IN_CHUNK) {
            let rows = plane
                .read_latest()
                .find::<TenantRow>()
                .filter(TenantRow::ID.is_in(chunk.iter().map(|tenant| tenant.as_uuid())))
                .filter(TenantRow::STATUS.is_in(GONE.map(|status| status.as_str().to_owned())))
                .select((TenantRow::ID,))
                .all()
                .await?;
            gone.extend(rows.into_iter().map(|(id,)| TenantId::from_uuid(id)));
        }
        // Khách đã đi mà còn sandbox sống: giữ gói tới khi sandbox bị xoá (sandbox chịu gói của khách gốc).
        let mut kept: BTreeSet<TenantId> = BTreeSet::new();
        for chunk in gone.chunks(super::IN_CHUNK) {
            let rows = plane
                .read_latest()
                .find::<SandboxRow>()
                .filter(
                    SandboxRow::SANDBOX_OF.is_in(chunk.iter().map(|tenant| Some(tenant.as_uuid()))),
                )
                .filter(SandboxRow::STATUS.is_in(LIVE.map(|status| status.as_str().to_owned())))
                .select((SandboxRow::SANDBOX_OF,))
                .all()
                .await?;
            kept.extend(rows.into_iter().filter_map(|(origin,)| origin.map(TenantId::from_uuid)));
        }
        let mut forgotten = 0;
        for tenant in gone.into_iter().filter(|tenant| !kept.contains(tenant)) {
            // Lỗi của một khách chỉ ghi log: các khách sau và các bước khác của lượt bảo trì vẫn chạy.
            match self.forget_tenant(tenant).await {
                Ok(true) => forgotten += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "plan rows of a gone tenant not removed; retried on the next run");
                }
            }
        }
        Ok(forgotten)
    }

    /// Deletes the assignment and the usage ledger of `tenant` (the same rows erasing a tenant deletes), under the
    /// plans lock: an assignment running at the same time finishes first. `false`: the tenant is no longer gone
    /// (reopened since it was found), nothing deleted.
    async fn forget_tenant(&self, tenant: TenantId) -> Result<bool, Error> {
        let plane = self.plane();
        // Handle của chính khách: mọi câu xoá tự lọc theo khách.
        let db = plane.tenant(tenant);
        let tx = db.begin_write().await?;
        crate::rows::lock_key(&tx.transaction, super::store::LOCK).await?;
        // Đọc lại trạng thái dưới khoá: khách được mở lại (và có thể vừa được gán gói) sau lúc tìm thì không đụng.
        let still_gone = tx
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .filter(TenantRow::STATUS.is_in(GONE.map(|status| status.as_str().to_owned())))
            .exists()
            .await?;
        if !still_gone {
            return Ok(false);
        }
        let key = TenantKey::new(tenant);
        tx.delete::<TenantPlanRow>().filter(TenantPlanRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<UsageRow>().filter(UsageRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<HoldRow>().filter(HoldRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<UsageRecordRow>().filter(UsageRecordRow::TENANT_ID.eq(key)).exec().await?;
        tx.commit().await?;
        self.cache.forget(&[tenant]);
        tracing::info!(tenant_id = %tenant, "plan and usage of a gone tenant removed");
        Ok(true)
    }
}
