//! Quét virus file tải lên bằng một máy quét cắm ngoài (ClamAV qua clamd, `clamd.rs`).
//!
//! - Không cấu hình máy quét (`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS` trống): file mới mang `unscanned` và dùng được
//!   ngay, như trước khi có tính năng này.
//! - Có máy quét: file mới mang `pending_scan`, và job [`SCAN_FILE`] được đẩy trong CÙNG transaction tạo dòng (có
//!   dòng thì có job). Mọi đường tạo file đi qua đây: tải qua máy chủ, tải thẳng lên S3 (sau khi xác nhận), upload
//!   session (sau khi ghép xong).
//! - Job đọc nội dung từ nơi lưu và gửi cho máy quét — ngoài request, không giữ transaction nào. Có kết quả thì một
//!   transaction ngắn ghi `clean` hay `infected` (kèm event `files.file_infected`), chỉ khi file còn `pending_scan`
//!   (quét lại hay xoá tài khoản chen giữa thì không ghi đè). Máy quét lỗi / chậm: job trả lỗi, hàng đợi thử lại
//!   với backoff; hết lượt (`gave_up`) hay máy quét từ chối hẳn file (quá cỡ) thì `scan_failed`.
//! - Tải xuống (REST, MCP, `Files::open` của module khác) chỉ cho `clean` và `unscanned`; còn lại trả lỗi rõ
//!   ([`ensure_downloadable`]). Trạng thái lạ cũng bị chặn (đóng khi nghi ngờ).
//! - File nhiễm bị cách ly: không xoá ngay; người có `files.manage` xem ở `GET /api/v1/files/quarantine` rồi xoá bằng
//!   `DELETE /api/v1/files/{id}` như mọi file. Quét lại (`POST /api/v1/files/{id}/scan`) cho file quét hỏng, file tải
//!   lên trước khi bật máy quét, hay khi mẫu virus mới ra.

mod clamd;
pub(crate) mod http;

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) use clamd::Clamd;

use crate::entity::{
    FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED,
};
use crate::events;
use crate::permissions::FILES_MANAGE;
use crate::service::{FileRecord, FileService, details, file_not_found, now};

/// Job quét một file.
pub(crate) const SCAN_FILE: &str = "files.scan_file";
/// Độ dài tối đa của `scan_threat` (cột `VARCHAR(255)`), theo ký tự.
const THREAT_MAX: usize = 255;

/// Kết quả của một lần quét.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Clean,
    /// Tên mẫu virus máy quét báo.
    Infected(String),
}

/// Quét không ra kết quả.
#[derive(Debug)]
pub(crate) enum ScanError {
    /// Lỗi tạm (mạng, máy quét bận, nơi lưu): thử lại sau.
    Retry(Error),
    /// Máy quét từ chối hẳn file này (vượt cỡ nó nhận): thử lại cũng vậy.
    Refused(String),
}

/// Máy quét virus. Trait để test cắm máy quét giả (sạch / nhiễm / lỗi / chậm) thay cho clamd.
#[autoxide_kernel::async_trait]
pub(crate) trait Scanner: Send + Sync {
    /// Quét `content` (đọc hết luồng).
    async fn scan(&self, content: ByteStream) -> Result<Verdict, ScanError>;
    /// Máy quét có trả lời không (cho `autoxide doctor`).
    async fn ping(&self) -> Result<(), Error>;
    /// Máy quét là gì, ở đâu (cho thông báo).
    fn describe(&self) -> String;
}

/// Máy quét đang dùng và thời gian tối đa của một lần quét.
#[derive(Clone)]
pub(crate) struct Scanning {
    pub scanner: Arc<dyn Scanner>,
    pub timeout: std::time::Duration,
}

/// Nội dung job [`SCAN_FILE`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ScanFileJob {
    pub file_id: Uuid,
    /// Lần yêu cầu quét (`files_file.scan_id`) job này phục vụ.
    pub scan_id: Uuid,
}

impl Job for ScanFileJob {
    const KIND: &'static str = SCAN_FILE;
}

impl FileService {
    /// Trạng thái quét của một file vừa tạo.
    pub(crate) fn initial_scan_status(&self) -> String {
        if self.scanning.is_some() { SCAN_PENDING } else { SCAN_UNSCANNED }.to_owned()
    }

    /// Mã lần quét của một file vừa tạo (`None`: không quét).
    pub(crate) fn initial_scan_id(&self) -> Option<Uuid> {
        self.scanning.is_some().then(Uuid::now_v7)
    }

    /// Đẩy job quét `file` trong `transaction` tạo nó, nếu file chờ quét.
    pub(crate) async fn queue_scan(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: &FileRow,
    ) -> Result<(), Error> {
        let Some(scan_id) = file.scan_id.filter(|_| file.scan_status == SCAN_PENDING) else {
            return Ok(());
        };
        // Một job cho mỗi lần yêu cầu quét.
        let options = EnqueueOptions::default().unique_while_pending(format!("scan:{scan_id}"));
        let job = ScanFileJob { file_id: file.id, scan_id };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    /// Thân job [`SCAN_FILE`]: quét file `id` nếu nó còn chờ đúng lần quét `scan_id`. `Err`: thử lại sau.
    pub(crate) async fn scan_file(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        scan_id: Uuid,
    ) -> Result<(), Error> {
        let Some(scanning) = &self.scanning else {
            // Máy chủ này không có máy quét (cấu hình lệch giữa các máy, hay vừa gỡ): trả lỗi để hàng đợi thử lại —
            // không "ăn" job để file kẹt `pending_scan`. Hết lượt thì `scan_failed`, quét lại được.
            return Err(Error::internal(
                "this server has no virus scanner configured (AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS)",
            ));
        };
        // `read_latest()`: thấy lần quét lại / kết quả vừa commit. Kể cả file trong thùng rác: khôi phục thì cần kết quả.
        let file = tenant
            .db()
            .read_latest()
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.eq(id))
            .one()
            .await?;
        let current =
            |file: &FileRow| file.scan_status == SCAN_PENDING && file.scan_id == Some(scan_id);
        let Some(file) = file.filter(current) else {
            return Ok(());
        };
        let stored = self.store(tenant).get(&file.storage_key()).await?.ok_or_else(|| {
            Error::internal(format!("the content of file {id} is missing from storage"))
        })?;
        let started = std::time::Instant::now();
        let outcome =
            tokio::time::timeout(scanning.timeout, scanning.scanner.scan(stored.content)).await;
        let verdict = match outcome {
            Err(_) => {
                metrics::counter!("files_scans_total", "result" => "error").increment(1);
                return Err(Error::internal(format!(
                    "the virus scan of file {id} took longer than {} seconds",
                    scanning.timeout.as_secs()
                )));
            }
            Ok(Err(ScanError::Retry(error))) => {
                metrics::counter!("files_scans_total", "result" => "error").increment(1);
                return Err(error);
            }
            Ok(Err(ScanError::Refused(reason))) => {
                metrics::counter!("files_scans_total", "result" => "failed").increment(1);
                tracing::warn!(file_id = %id, reason, "virus scanner refused a file");
                return self.mark_scan_failed(tenant, id, scan_id, &reason).await;
            }
            Ok(Ok(verdict)) => verdict,
        };
        metrics::histogram!("files_scan_seconds").record(started.elapsed().as_secs_f64());
        self.record_verdict(tenant, &file, scan_id, verdict).await
    }

    /// Ghi kết quả lần quét `scan_id` của `file`, chỉ khi file còn chờ đúng lần quét đó; file nhiễm kèm event
    /// `files.file_infected`.
    async fn record_verdict(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        scan_id: Uuid,
        verdict: Verdict,
    ) -> Result<(), Error> {
        let (status, threat) = match &verdict {
            Verdict::Clean => (SCAN_CLEAN, None),
            Verdict::Infected(name) => (SCAN_INFECTED, Some(threat_name(name))),
        };
        let transaction = tenant.db().begin_write().await?;
        let updated = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::SCAN_STATUS, status.to_owned())
            .set(FileRow::SCAN_THREAT, threat.clone())
            .set(FileRow::SCANNED_AT, Some(now()))
            .filter(FileRow::ID.eq(file.id))
            .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
            .filter(FileRow::SCAN_ID.eq(Some(scan_id)))
            .exec()
            .await?;
        if updated == 0 {
            // Quét lại, hay file đã bị xoá hẳn, chen giữa: kết quả này cũ.
            transaction.rollback().await?;
            return Ok(());
        }
        if let Some(threat) = threat {
            let event = events::FileInfected {
                file_id: file.id,
                file: details(file),
                threat: threat.clone(),
            };
            let subject = events::file_subject(file.id);
            record(&self.outbox, &transaction, tenant, subject, &event).await?;
            transaction.commit().await?;
            tracing::warn!(file_id = %file.id, threat, "virus found; file quarantined");
            metrics::counter!("files_scans_total", "result" => "infected").increment(1);
            return Ok(());
        }
        transaction.commit().await?;
        tracing::info!(file_id = %file.id, "virus scan clean");
        metrics::counter!("files_scans_total", "result" => "clean").increment(1);
        Ok(())
    }

    /// File `id` còn chờ đúng lần quét `scan_id` thì thành `scan_failed` với lý do `reason`.
    pub(crate) async fn mark_scan_failed(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        scan_id: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::SCAN_STATUS, SCAN_FAILED.to_owned())
            .set(FileRow::SCAN_THREAT, Some(threat_name(reason)))
            .set(FileRow::SCANNED_AT, Some(now()))
            .filter(FileRow::ID.eq(id))
            .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
            .filter(FileRow::SCAN_ID.eq(Some(scan_id)))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Quét lại file `id` (`files.manage`): file về `pending_scan` (chưa tải xuống được) và job quét được đẩy.
    pub(crate) async fn rescan(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        principal.require(&FILES_MANAGE)?;
        if self.scanning.is_none() {
            return Err(Error::conflict(
                "files.scan_unavailable",
                "No virus scanner is configured (AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS), so files cannot be scanned.",
            ));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: hai lệnh quét lại cùng lúc không tạo hai lần quét.
        let locked =
            transaction.find::<FileRow>().for_update().filter(FileRow::ID.eq(id)).one().await?;
        let Some(locked) = locked else {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        };
        if locked.scan_status == SCAN_PENDING && locked.scan_id.is_some() {
            // Đang chờ một lần quét (job của nó còn đó): không cần lần mới.
            transaction.rollback().await?;
            return Ok(locked);
        }
        let updated = transaction
            .update::<FileRow>()
            .set(FileRow::SCAN_STATUS, SCAN_PENDING.to_owned())
            .set(FileRow::SCAN_THREAT, None::<String>)
            .set(FileRow::SCANNED_AT, None::<autoxide_kernel::time::Timestamp>)
            .set(FileRow::SCAN_ID, Some(Uuid::now_v7()))
            .filter(FileRow::ID.eq(id))
            .returning()
            .await?;
        let Some(file) = updated.into_iter().next() else {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        };
        self.queue_scan(&transaction, tenant, &file).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "virus scan requested again");
        Ok(file)
    }

    /// Khu cách ly: một trang file nhiễm của mọi người — kể cả file đã vào thùng rác trước khi có kết quả — mới tải
    /// trước (mặc định). `files.manage`.
    pub(crate) async fn quarantine(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FileRecord>, Error> {
        principal.require(&FILES_MANAGE)?;
        tenant
            .db()
            .read()
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::SCAN_STATUS.eq(SCAN_INFECTED.to_owned()))
            .page(FileRow::ID, page)
            .await
    }
}

/// Ghi event `event` trong `transaction`; người làm là hệ thống (job quét).
async fn record(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    subject: Option<String>,
    event: &events::FileInfected,
) -> Result<(), Error> {
    outbox.record(transaction, tenant, Actor::system(), subject, event).await
}

/// Tên mẫu / lý do, cắt cho vừa cột.
fn threat_name(name: &str) -> String {
    name.chars().take(THREAT_MAX).collect()
}

/// File `file` có được tải xuống không: chỉ `clean` (đã quét sạch) và `unscanned` (không có máy quét lúc tải lên).
pub(crate) fn ensure_downloadable(file: &FileRow) -> Result<(), Error> {
    let id = file.id;
    match file.scan_status.as_str() {
        SCAN_CLEAN | SCAN_UNSCANNED => Ok(()),
        SCAN_INFECTED => Err(Error::conflict(
            "files.infected",
            "File `{id}` contains a virus and is quarantined: it cannot be downloaded.",
        )
        .with_param("id", id)),
        SCAN_FAILED => Err(Error::conflict(
            "files.scan_failed",
            "File `{id}` could not be scanned for viruses, so it cannot be downloaded. Someone with \
             `files.manage` can scan it again.",
        )
        .with_param("id", id)),
        // `pending_scan`, hay trạng thái lạ: đóng khi nghi ngờ.
        _ => Err(Error::conflict(
            "files.scan_pending",
            "File `{id}` is being scanned for viruses. Try again in a moment.",
        )
        .with_param("id", id)),
    }
}

/// Chỉ người có `files.manage` xoá (vào thùng rác hay vĩnh viễn) được file nhiễm: nó nằm trong khu cách ly tới khi
/// người quản lý xử lý, chủ file không tự xoá mất dấu được.
pub(crate) fn ensure_removable(principal: &Principal, file: &FileRow) -> Result<(), Error> {
    if file.scan_status == SCAN_INFECTED && !principal.has(&FILES_MANAGE) {
        return Err(Error::conflict(
            "files.quarantined",
            "File `{id}` contains a virus and is quarantined: only someone with `files.manage` can delete it.",
        )
        .with_param("id", file.id));
    }
    Ok(())
}

/// Chạy job [`SCAN_FILE`].
pub(crate) struct ScanFile {
    pub service: Arc<FileService>,
}

impl ScanFile {
    fn target(job: &JobContext) -> Result<(&TenantContext, ScanFileJob), Error> {
        let payload: ScanFileJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("a scan job without tenant"))?;
        Ok((tenant, payload))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for ScanFile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (tenant, payload) = Self::target(job)?;
        self.service.scan_file(tenant, payload.file_id, payload.scan_id).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Ok((tenant, ScanFileJob { file_id: id, scan_id })) = Self::target(job) else { return };
        tracing::warn!(file_id = %id, error, "virus scan gave up");
        let reason = "the virus scanner did not answer after several attempts";
        if let Err(error) = self.service.mark_scan_failed(tenant, id, scan_id, reason).await {
            // File còn `pending_scan` (vẫn bị chặn tải xuống); quét lại hay `autoxide jobs retry` xử lý tiếp.
            tracing::warn!(file_id = %id, error = %error, "cannot mark a file as scan_failed");
        }
    }
}

/// Bước kiểm của `autoxide doctor`: máy quét trả lời PING.
pub(crate) struct ScannerProbe {
    pub scanner: Arc<dyn Scanner>,
}

#[autoxide_kernel::async_trait]
impl Probe for ScannerProbe {
    async fn probe(&self) -> Finding {
        match self.scanner.ping().await {
            Ok(()) => Finding::ok(format!("The virus scanner ({}) answers.", self.scanner.describe())),
            Err(error) => Finding::failed(format!(
                "the virus scanner ({}) does not answer: {error}",
                self.scanner.describe()
            ))
            .with_hint(
                "Start clamd with TCPSocket enabled, or fix AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS. Until it \
                 answers, new files cannot be downloaded.",
            ),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod http_tests;
