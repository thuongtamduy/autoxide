//! Quét lại hàng loạt (`POST /api/v1/files/scan`, tool `rescan_files`): mọi file của khách mang các trạng thái quét
//! được chọn về `pending_scan` và được quét lại — file tải lên trước khi có máy quét (`unscanned`, vốn tải được mãi),
//! file quét hỏng, hay cả file đã `clean` khi mẫu virus mới ra. Chạy nền theo lô: mỗi job đổi tối đa [`BATCH`] file
//! (một transaction ngắn, mỗi file một job quét như quét lại từng file) rồi xếp job cho lô kế, nên khách nhiều file
//! không giữ transaction hay worker lâu. Hết file thì tới chứng cứ mà file gốc đã mất: không đường nào khác quét lại được chúng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{
    FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED,
};
use crate::permissions::FILES_MANAGE;
use crate::service::FileService;

/// Job đổi một lô file sang `pending_scan`.
pub(crate) const RESCAN_FILES: &str = "files.rescan_files";

/// Số file mỗi lô.
const BATCH: u64 = 200;

/// Trạng thái chọn được để quét lại (`pending_scan` đang chờ sẵn).
const RESCANNABLE: [&str; 4] = [SCAN_UNSCANNED, SCAN_FAILED, SCAN_CLEAN, SCAN_INFECTED];

/// Nội dung job [`RESCAN_FILES`]: một trạng thái, đi theo `id` tăng dần từ sau `after`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RescanFilesJob {
    pub status: String,
    pub after: Option<Uuid>,
    /// Lô của chứng cứ mà file gốc đã mất (`evidence.rs`), sau khi hết lô file; `after` là ID chứng cứ.
    #[serde(default)]
    pub evidence: bool,
}

impl Job for RescanFilesJob {
    const KIND: &'static str = RESCAN_FILES;
}

impl FileService {
    /// Xếp việc quét lại mọi file của khách mang một trong `statuses` (`files.manage`); trả các trạng thái đã nhận
    /// (sắp, bỏ trùng). Lệnh lặp lại khi lượt trước của cùng trạng thái chưa bắt đầu thì không xếp thêm.
    pub(crate) async fn rescan_files(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        statuses: Vec<String>,
    ) -> Result<Vec<String>, Error> {
        principal.require(&FILES_MANAGE)?;
        let mut problems = Vec::new();
        if statuses.is_empty() {
            problems.push(FieldError::new(
                "scan_status",
                "length",
                "must list at least one of `unscanned`, `scan_failed`, `clean`, `infected`",
            ));
        }
        for (index, status) in statuses.iter().enumerate() {
            if !RESCANNABLE.contains(&status.as_str()) {
                problems.push(FieldError::new(
                    format!("scan_status[{index}]"),
                    "invalid",
                    "must be `unscanned`, `scan_failed`, `clean` or `infected`",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.ensure_scanner()?;
        let mut statuses = statuses;
        statuses.sort();
        statuses.dedup();
        let transaction = tenant.db().begin_write().await?;
        for status in &statuses {
            let job = RescanFilesJob { status: status.clone(), after: None, evidence: false };
            enqueue(&self.jobs, &transaction, tenant, &job).await?;
        }
        transaction.commit().await?;
        tracing::info!(statuses = ?statuses, "virus scan of every file requested again");
        Ok(statuses)
    }

    /// Thân job [`RESCAN_FILES`]: đổi một lô file mang `job.status` sang `pending_scan` (mã quét mới, job quét), rồi
    /// xếp lô kế nếu còn. Không có máy quét (cấu hình lệch giữa các máy): lỗi để hàng đợi thử lại.
    pub(crate) async fn rescan_batch(
        &self,
        tenant: &TenantContext,
        job: &RescanFilesJob,
    ) -> Result<(), Error> {
        self.ensure_scanner()?;
        let transaction = tenant.db().begin_write().await?;
        if job.evidence {
            let batch = (job.after, BATCH);
            let after = self.rescan_evidence(&transaction, tenant, &job.status, batch).await?;
            if after.is_some() {
                enqueue(&self.jobs, &transaction, tenant, &RescanFilesJob { after, ..job.clone() })
                    .await?;
            }
            return transaction.commit().await;
        }
        let mut select = transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::SCAN_STATUS.eq(job.status.clone()));
        if let Some(after) = job.after {
            select = select.filter(FileRow::ID.gt(after));
        }
        // Index `files_file_scan_idx` (`tenant_id`, `scan_status`, `id`).
        let ids: Vec<(Uuid,)> =
            select.order_asc(FileRow::ID).select((FileRow::ID,)).limit(BATCH).all().await?;
        let mut last = None;
        for (id,) in &ids {
            last = Some(*id);
            // Điều kiện trạng thái lặp lại trong `UPDATE`: lần quét lại từng file chen giữa thì không đè.
            let updated = transaction
                .update::<FileRow>()
                .with_deleted()
                .set(FileRow::SCAN_STATUS, SCAN_PENDING.to_owned())
                .set(FileRow::SCAN_THREAT, None::<String>)
                .set(FileRow::SCANNED_AT, None::<Timestamp>)
                .set(FileRow::SCAN_ID, Some(Uuid::now_v7()))
                .set(FileRow::UPDATED_AT, Timestamp::now())
                .filter(FileRow::ID.eq(*id))
                .filter(FileRow::SCAN_STATUS.eq(job.status.clone()))
                .returning()
                .await?;
            for file in &updated {
                self.queue_scan(&transaction, tenant, file).await?;
            }
        }
        // Hết file thì sang chứng cứ không còn file gốc.
        let evidence = (ids.len() as u64) < BATCH;
        let after = last.filter(|_| !evidence);
        let next = RescanFilesJob { status: job.status.clone(), after, evidence };
        enqueue(&self.jobs, &transaction, tenant, &next).await?;
        transaction.commit().await?;
        tracing::info!(status = job.status, files = ids.len(), "files queued for a new virus scan");
        Ok(())
    }

    /// Có máy quét; không thì `files.scan_unavailable`.
    pub(crate) fn ensure_scanner(&self) -> Result<(), Error> {
        if self.scanning.is_some() {
            return Ok(());
        }
        Err(Error::conflict(
            "files.scan_unavailable",
            "No virus scanner is configured (a scanner module, or AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS), so files \
             cannot be scanned.",
        ))
    }
}

/// Xếp job lô `job`; một job chờ cho mỗi (trạng thái, vị trí).
async fn enqueue(
    jobs: &JobQueue,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    job: &RescanFilesJob,
) -> Result<(), Error> {
    let at = job.after.map_or_else(|| "start".to_owned(), |id| id.to_string());
    let (of, status) = (if job.evidence { "evidence" } else { "rescan" }, &job.status);
    let options = EnqueueOptions::default().unique_while_pending(format!("{of}:{status}:{at}"));
    jobs.enqueue(transaction, tenant, job, options).await.map(drop)
}

/// Chạy job [`RESCAN_FILES`].
pub(crate) struct RescanFiles {
    pub service: Arc<FileService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for RescanFiles {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RescanFilesJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("a rescan job without tenant"))?;
        self.service.rescan_batch(tenant, &payload).await
    }
}
