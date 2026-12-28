//! Quét lại hàng loạt (`POST /api/v1/files/scan`, tool `rescan_files`): mọi file của khách mang các trạng thái quét
//! được chọn về `pending_scan` và được quét lại — file tải lên trước khi có máy quét (`unscanned`, vốn tải được mãi),
//! file quét hỏng, hay cả file đã `clean` khi mẫu virus mới ra. Chạy nền theo lô: mỗi job đổi tối đa [`BATCH`] file
//! (một transaction ngắn, mỗi file một job quét như quét lại từng file) rồi xếp job cho lô kế, nên khách nhiều file
//! không giữ transaction hay worker lâu. Hết file thì tới chứng cứ mà file gốc đã mất: không đường nào khác quét lại được chúng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{EvidenceRow, FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_UNSCANNED};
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
    /// (sắp, bỏ trùng). Lệnh lặp lại khi lô đầu của lượt trước cùng trạng thái chưa xong thì không xếp thêm.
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
        let files = select.order_asc(FileRow::ID).limit(BATCH).for_update().all().await?;
        let ids: Vec<Uuid> = files.into_iter().map(|file| file.id).collect();
        // Rồi khoá chứng cứ của chúng theo ID, như lệnh bỏ giữ: bên dưới sửa theo từng file, thứ tự khác.
        let held =
            transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.is_in(ids.clone()));
        held.order_asc(EvidenceRow::ID).for_update().all().await?;
        let mut last = None;
        for id in &ids {
            last = Some(*id);
            // Điều kiện trạng thái lặp lại trong `UPDATE`: lần quét lại từng file chen giữa thì không đè.
            let which = Cond::all().with(FileRow::SCAN_STATUS.eq(job.status.clone()));
            self.scan_again_if(&transaction, tenant, *id, which).await?;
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
