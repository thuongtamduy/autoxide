//! Việc nền của định danh (KYC): xử lý callback đã lưu, và lượt hằng ngày cho hết hạn hồ sơ đã xác thực quá hạn,
//! xoá callback cũ. Tách khỏi `kyc.rs` theo trách nhiệm (giới hạn độ dài file).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::{Callback, ProcessCallback, Profile, profile_payload, subject_of};
use crate::events;
use crate::service::{ComplianceService, now};

impl ComplianceService {
    /// Hồ sơ đã xác thực quá hạn → `expired` (job hằng ngày, mọi database).
    pub(crate) async fn expire_profiles(&self, job: &JobContext) -> Result<u64, Error> {
        // Việc nền quét mọi khách của database của job (handle mọi khách, chủ ý không lọc khách).
        let every = job.all_tenants("expired KYC profiles are found in every tenant");
        let due: Vec<(Uuid, Uuid)> = every
            .read()
            .find::<Profile>()
            .filter(Profile::STATUS.eq("verified".to_owned()))
            .filter(Profile::EXPIRES_AT.lt(Some(Timestamp::now())))
            .limit(500)
            .all()
            .await?
            .into_iter()
            .map(|row| (row.tenant_id.as_uuid(), row.id))
            .collect();
        let mut expired = 0;
        for (tenant, id) in due {
            let tenant = self.tenant(TenantId::from_uuid(tenant)).await?;
            let transaction = tenant.db().begin_write().await?;
            let Some(row) =
                transaction.find::<Profile>().filter(Profile::ID.eq(id)).for_update().one().await?
            else {
                continue;
            };
            if row.status != "verified" {
                continue;
            }
            let mut saved = row;
            saved.status = "expired".to_owned();
            saved.verified_document_hash = None;
            saved.updated_at = now();
            transaction
                .update::<Profile>()
                .set(Profile::STATUS, saved.status.clone())
                .set(Profile::VERIFIED_DOCUMENT_HASH, None)
                .set(Profile::UPDATED_AT, saved.updated_at)
                .filter(Profile::ID.eq(saved.id))
                .exec()
                .await?;
            let event = events::KycExpired(profile_payload(&saved));
            self.outbox
                .record(&transaction, &tenant, Actor::system(), subject_of(&saved), &event)
                .await?;
            transaction.commit().await?;
            expired += 1;
        }
        // Callback cũ quá hạn lưu: xoá.
        purge_callbacks(self.callback_retention_days, every).await?;
        Ok(expired)
    }
}

/// Xoá callback đã xử lý của nhà cung cấp định danh quá `callback_retention_days` ngày, ở mọi khách của database
/// (`every`). Việc nền quét mọi khách của database, chủ ý không lọc khách (rà soát bảo mật 2026-11). Dùng chung cho
/// module bật (`expire_profiles`) và tắt ([`DormantKycCleanup`]).
async fn purge_callbacks(
    callback_retention_days: i64,
    every: autoxide_kernel::db::AllTenants<'_>,
) -> Result<(), Error> {
    let before: Timestamp = Timestamp::now() - Duration::from_hours(24 * callback_retention_days);
    let transaction = every.begin_write().await?;
    transaction
        .delete::<Callback>()
        .filter(Callback::RECEIVED_AT.lt(before))
        .filter(Callback::PROCESSED_AT.is_not_null())
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Lịch `compliance.kyc_expiry` khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): chỉ
/// phần xoá theo hạn lưu — callback của nhà cung cấp định danh quá hạn, mã xác thực điện thoại và dấu vết đăng nhập
/// bằng số điện thoại quá hạn. Hết hạn hồ sơ KYC là việc nghiệp vụ (đổi trạng thái, phát event), không chạy khi tắt.
pub(crate) struct DormantKycCleanup {
    pub callback_retention_days: i64,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantKycCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let every = job.all_tenants("KYC callbacks past retention (module turned off)");
        purge_callbacks(self.callback_retention_days, every).await?;
        crate::verification::purge_challenge_records(job).await.map(|_| ())
    }
}

/// Job `compliance.kyc_process`.
pub(crate) struct ProcessJob(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ProcessJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ProcessCallback =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("compliance.kyc_process needs a tenant"))?;
        self.0.process_callback(tenant, payload.callback_id).await
    }
}

/// Lịch `compliance.kyc_expiry` (hằng ngày, mọi database).
pub(crate) struct ExpiryJob(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpiryJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_profiles(job).await?;
        // Mã một lần xác thực số điện thoại đã quá hạn giữ: xoá cùng lượt hằng ngày.
        self.0.purge_challenges(job).await.map(|_| ())
    }
}
