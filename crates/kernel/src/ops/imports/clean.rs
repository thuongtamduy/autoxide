//! The cleanup of a tenant's imports, `kernel.clean_imports`: one job per tenant that has imported, queued with its
//! first import. Each day it deletes the tenant's runs older than `AUTOXIDE_IMPORT_RETENTION_DAYS` with their errors
//! and any file left, and uploads cut off for more than a day; then it puts itself off for a day.
//
// Vì sao job theo khách tự hoãn thay vì lịch quét mọi khách: không cần lý do xuyên khách, và job không bao giờ "xong"
// nên lượt nhập tạo đúng lúc job vừa kết thúc không bị bỏ sót (không có khe giữa "hết lượt để dọn" và "xếp job mới").

use serde::{Deserialize, Serialize};

use crate::db::Queries as _;
use crate::error::Error;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler};
use crate::time::{Duration, Timestamp};

use super::rows::{ChunkRow, ErrorRow, ImportRunRow};

/// The cleanup job.
pub(crate) const CLEAN_IMPORTS: &str = "kernel.clean_imports";

/// Runs deleted per pass, and passes per job.
const BATCH: u64 = 500;
const PASSES: usize = 20;

/// An upload that has not finished after this long was cut off: its run and pieces are deleted.
const STALE_UPLOAD: Duration = Duration::from_hours(24);

/// How long the job waits between two cleanups.
const EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Payload of `kernel.clean_imports` (nothing: the job works on its tenant).
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct CleanTenantImports {}

impl Job for CleanTenantImports {
    const KIND: &'static str = CLEAN_IMPORTS;
}

/// Queues the cleanup of the tenant (in the transaction of a new import), unless it is already waiting.
pub(crate) fn options() -> EnqueueOptions {
    EnqueueOptions::default()
        .run_at(Timestamp::now() + Duration::from_std(EVERY))
        .unique_while_pending(CLEAN_IMPORTS)
}

/// The cleanup job.
pub(crate) struct CleanImports {
    pub(crate) retention: Duration,
}

#[async_trait::async_trait]
impl JobHandler for CleanImports {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("an import cleanup without a tenant"))?;
        let now = Timestamp::now();
        let (expired, stale) = (now - self.retention, now - STALE_UPLOAD);
        let mut deleted = 0;
        for _ in 0..PASSES {
            let read = tenant.db().read_latest();
            let mut ids: Vec<(uuid::Uuid,)> = read
                .find::<ImportRunRow>()
                .filter(ImportRunRow::UPDATED_AT.lt(expired))
                .order_asc(ImportRunRow::UPDATED_AT)
                .limit(BATCH)
                .select((ImportRunRow::ID,))
                .all()
                .await?;
            let cut_off: Vec<(uuid::Uuid,)> = read
                .find::<ImportRunRow>()
                .filter(ImportRunRow::UPDATED_AT.lt(stale))
                .filter(ImportRunRow::STATUS.eq("uploading".to_owned()))
                .order_asc(ImportRunRow::UPDATED_AT)
                .limit(BATCH)
                .select((ImportRunRow::ID,))
                .all()
                .await?;
            let full = ids.len() as u64 == BATCH || cut_off.len() as u64 == BATCH;
            ids.extend(cut_off);
            let mut ids: Vec<uuid::Uuid> = ids.into_iter().map(|(id,)| id).collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.is_empty() {
                break;
            }
            let transaction = tenant.db().begin_write().await?;
            transaction
                .delete::<ErrorRow>()
                .filter(ErrorRow::IMPORT_ID.is_in(ids.clone()))
                .exec()
                .await?;
            transaction
                .delete::<ChunkRow>()
                .filter(ChunkRow::IMPORT_ID.is_in(ids.clone()))
                .exec()
                .await?;
            deleted += transaction
                .delete::<ImportRunRow>()
                .filter(ImportRunRow::ID.is_in(ids))
                .exec()
                .await?;
            transaction.commit().await?;
            if !full {
                break;
            }
        }
        if deleted > 0 {
            tracing::info!(tenant_id = %tenant.id(), deleted, "old imports deleted");
        }
        // Không bao giờ xong: hoãn tới ngày mai (không tính lượt thử, không vào dead-letter).
        Err(crate::job::defer::Deferred::by(EVERY).into())
    }
}
