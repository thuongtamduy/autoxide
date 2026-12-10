//! The daily cleanup `kernel.clean_imports` (one job per database): deletes the runs older than
//! `AUTOXIDE_IMPORT_RETENTION_DAYS` with their errors and any file left, and uploads that never finished after a day.

use crate::db::{Queries as _, TenantKey};
use crate::error::Error;
use crate::job::{JobContext, JobHandler, Schedule};
use crate::tenancy::CrossTenant;
use crate::time::{Duration, Timestamp};

use super::rows::{ChunkRow, ErrorRow, ImportRunRow};

/// The cleanup job, also the name of its schedule.
pub(crate) const CLEAN_IMPORTS: &str = "kernel.clean_imports";

/// Why the cleanup reaches the runs of every tenant of a database.
pub(crate) const CLEAN_REASON: CrossTenant = CrossTenant::new(
    "kernel.clean_imports",
    "The daily cleanup of bulk imports (one job per database) deletes the runs of every tenant older than the \
     retention period, with their row errors and any uploaded file left.",
);

/// Runs deleted per pass, and passes per job.
const BATCH: u64 = 500;
const PASSES: usize = 20;

/// An upload that has not finished after this long was cut off: its run and pieces are deleted.
const STALE_UPLOAD: Duration = Duration::from_hours(24);

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN_IMPORTS, CLEAN_IMPORTS, std::time::Duration::from_secs(24 * 3600))
}

/// The cleanup job.
pub(crate) struct CleanImports {
    pub(crate) retention: Duration,
}

#[async_trait::async_trait]
impl JobHandler for CleanImports {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&CLEAN_REASON)?;
        let now = Timestamp::now();
        let expired = now - self.retention;
        let stale = now - STALE_UPLOAD;
        let mut deleted = 0;
        for _ in 0..PASSES {
            // tenant-scope: job dọn của cả database (một job mỗi database), xoá lượt quá hạn của mọi khách.
            let mut runs = sweep
                .read()
                .find::<ImportRunRow>()
                .filter(ImportRunRow::UPDATED_AT.lt(expired))
                .order_asc(ImportRunRow::UPDATED_AT)
                .limit(BATCH)
                .select((ImportRunRow::TENANT_ID, ImportRunRow::ID))
                .all()
                .await?;
            // tenant-scope: như trên — lượt tải lên bị cắt giữa chừng (quá một ngày chưa xong).
            let cut_off = sweep
                .read()
                .find::<ImportRunRow>()
                .filter(ImportRunRow::UPDATED_AT.lt(stale))
                .filter(ImportRunRow::STATUS.eq("uploading".to_owned()))
                .order_asc(ImportRunRow::UPDATED_AT)
                .limit(BATCH)
                .select((ImportRunRow::TENANT_ID, ImportRunRow::ID))
                .all()
                .await?;
            let full = runs.len() as u64 == BATCH || cut_off.len() as u64 == BATCH;
            runs.extend(cut_off);
            if runs.is_empty() {
                break;
            }
            deleted += delete(&sweep, &runs).await?;
            if !full {
                break;
            }
        }
        if deleted > 0 {
            tracing::info!(deleted, "old imports deleted");
        }
        Ok(())
    }
}

/// Deletes `runs` (tenant, id) with their errors and pieces, in one transaction.
async fn delete(
    sweep: &crate::db::AllTenants<'_>,
    runs: &[(TenantKey, uuid::Uuid)],
) -> Result<u64, Error> {
    let ids: Vec<uuid::Uuid> = runs.iter().map(|(_, id)| *id).collect();
    let transaction = sweep.begin_write().await?;
    // tenant-scope: ID của lượt là UUID riêng của mỗi lượt, đã lấy từ dòng của đúng khách ở trên.
    transaction.delete::<ErrorRow>().filter(ErrorRow::IMPORT_ID.is_in(ids.clone())).exec().await?;
    // tenant-scope: như trên.
    transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.is_in(ids.clone())).exec().await?;
    // tenant-scope: như trên.
    let deleted =
        transaction.delete::<ImportRunRow>().filter(ImportRunRow::ID.is_in(ids)).exec().await?;
    transaction.commit().await?;
    Ok(deleted)
}
