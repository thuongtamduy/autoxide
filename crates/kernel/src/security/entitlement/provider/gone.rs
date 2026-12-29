//! Tenants that are gone (`deleted`, `merged` into another tenant, or `abandoned`: set aside to be deleted, never
//! serving again): their own levels and usage ledger are taken away, as erasing a tenant does in its own transaction.
//! A merge leaves the rows behind (the tenant row stays as a tombstone); without this, the upkeep would keep
//! reconciling and listing a tenant that no longer serves.
//!
//! A gone tenant that still has a live sandbox keeps its rows until the sandbox is removed: the sandbox takes the
//! levels of the tenant it copies, and forgetting them would leave the sandbox on the default levels alone. The status
//! is read again under the lock of the tenant's row before deleting: a tenant reopened meanwhile keeps everything.

use std::collections::BTreeSet;

use super::ledger::UPKEEP;
use super::rows::{HoldRow, TenantLimitsRow, UsageRecordRow, UsageRow};
use super::{IN_CHUNK, LimitService};
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::admin::TenantRow;
use crate::tenancy::sandbox::entity::SandboxRow;
use crate::tenancy::{TenantId, TenantStatus};

/// Statuses of a tenant that no longer serves (the final statuses, [`TenantStatus::is_final`]).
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

impl LimitService {
    /// Takes away the levels and the usage ledger of every gone tenant that still has them; returns how many tenants.
    pub(super) async fn forget_gone(&self) -> Result<usize, Error> {
        let plane = self.plane();
        let every = plane.sweep_all_tenants(&UPKEEP)?;
        let latest = every.read_latest();
        let own =
            latest.find::<TenantLimitsRow>().select((TenantLimitsRow::TENANT_ID,)).all().await?;
        let ledger = latest
            .find::<UsageRow>()
            .select((UsageRow::TENANT_ID,))
            .group_by(UsageRow::TENANT_ID)
            .all()
            .await?;
        let holders: BTreeSet<TenantId> = own
            .into_iter()
            .chain(ledger)
            .map(|(tenant,)| TenantId::from_uuid(tenant.as_uuid()))
            .collect();
        let holders: Vec<TenantId> = holders.into_iter().collect();
        let mut gone: Vec<TenantId> = Vec::new();
        for chunk in holders.chunks(IN_CHUNK) {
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
        // Khách đã đi mà còn sandbox sống: giữ mức tới khi sandbox bị xoá (sandbox chịu mức của khách gốc).
        let mut kept: BTreeSet<TenantId> = BTreeSet::new();
        for chunk in gone.chunks(IN_CHUNK) {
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
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "limits of a gone tenant not removed; retried on the next run");
                }
            }
        }
        Ok(forgotten)
    }

    /// Deletes the levels and the usage ledger of `tenant` (the same rows erasing a tenant deletes). `false`: the
    /// tenant is no longer gone (reopened since it was found), nothing deleted.
    async fn forget_tenant(&self, tenant: TenantId) -> Result<bool, Error> {
        let plane = self.plane();
        // Handle của chính khách: mọi câu xoá tự lọc theo khách.
        let db = plane.tenant(tenant);
        let tx = db.begin_write().await?;
        // Đọc lại trạng thái và khoá dòng khách (như lúc đặt mức): khách được mở lại sau lúc tìm thì không đụng.
        let still_gone = tx
            .find::<TenantRow>()
            .for_update()
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .filter(TenantRow::STATUS.is_in(GONE.map(|status| status.as_str().to_owned())))
            .one()
            .await?
            .is_some();
        if !still_gone {
            return Ok(false);
        }
        let key = crate::db::TenantKey::new(tenant);
        tx.delete::<TenantLimitsRow>().filter(TenantLimitsRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<UsageRow>().filter(UsageRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<HoldRow>().filter(HoldRow::TENANT_ID.eq(key)).exec().await?;
        tx.delete::<UsageRecordRow>().filter(UsageRecordRow::TENANT_ID.eq(key)).exec().await?;
        tx.commit().await?;
        self.cache.clear();
        tracing::info!(tenant_id = %tenant, "limits and usage of a gone tenant removed");
        Ok(true)
    }
}
