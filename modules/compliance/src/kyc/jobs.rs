//! Việc nền của định danh (KYC): xử lý callback đã lưu, và lượt hằng ngày cho hết hạn hồ sơ đã xác thực quá hạn,
//! xoá callback cũ. Tách khỏi `kyc.rs` theo trách nhiệm (giới hạn độ dài file, D-20261118-file-length).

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
        let before: Timestamp =
            Timestamp::now() - Duration::from_hours(24 * self.callback_retention_days);
        // Việc nền quét mọi khách của database, chủ ý không lọc khách (rà soát bảo mật 2026-11).
        let transaction = every.begin_write().await?;
        transaction
            .delete::<Callback>()
            .filter(Callback::RECEIVED_AT.lt(before))
            .filter(Callback::PROCESSED_AT.is_not_null())
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(expired)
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
