//! Quét virus file tải lên bằng một máy quét cắm ngoài: máy quét do module khác công bố (`api::Scanner`, dùng nếu có
//! — `Manifest::optional`), hay bộ nối clamd dựng sẵn (`clamd.rs`, `AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`); có cả hai là
//! lỗi khởi động ([`choose_scanner`]).
//!
//! - Không có máy quét: file mới mang `unscanned` và dùng được ngay, như trước khi có tính năng này.
//! - Có máy quét: file mới mang `pending_scan`, và job [`SCAN_FILE`] được đẩy trong CÙNG transaction tạo dòng (có
//!   dòng thì có job). Mọi file tạo ra đều qua đây: lúc hoàn tất một lượt tải lên (`uploads.rs`).
//! - Job đọc nội dung từ nơi lưu và gửi cho máy quét — ngoài request, không giữ transaction nào. Có kết quả thì một
//!   transaction ngắn ghi `clean` hay `infected` (kèm event `files.file_infected`), chỉ khi file còn `pending_scan`
//!   (quét lại hay xoá tài khoản chen giữa thì không ghi đè). Máy quét lỗi / chậm: job trả lỗi, hàng đợi thử lại
//!   với backoff; hết lượt (`gave_up`) hay máy quét từ chối hẳn file (quá cỡ) thì `scan_failed`.
//! - Tải xuống (REST, MCP, `Files::open` của module khác) chỉ cho `clean` và `unscanned`; còn lại trả lỗi rõ
//!   ([`ensure_downloadable`]). Trạng thái lạ cũng bị chặn (đóng khi nghi ngờ).
//! - File nhiễm bị cách ly: không xoá ngay; người có `files.manage` xem ở `GET /api/v1/files/quarantine` rồi xoá bằng
//!   `DELETE /api/v1/files/{id}` như mọi file. Quét lại (`POST /api/v1/files/{id}/scan`) cho file quét hỏng, file tải
//!   lên trước khi bật máy quét, hay khi mẫu virus mới ra; cả loạt theo trạng thái (`POST /api/v1/files/scan`,
//!   `bulk`). Quét lại khi lần trước còn đang chờ (kể cả chờ thử lại theo backoff) không tạo job thứ hai; mỗi kết quả chỉ ghi cho đúng mã quét của nó (`scan_id`), không đè lần khác.
//! - Gộp khách đóng một file mà hai bên biết khác nhau (`merge.rs`): `pending_scan` chưa có `scan_id`; job cũ của nó hay job dọn mỗi giờ xếp
//!   lần quét.
//! - Không bao giờ kẹt `pending_scan`: tiến trình chết đúng trước khi job kịp đánh dấu `scan_failed` thì file chờ quá
//!   [`scan_deadline`](FileService::scan_deadline) (mọi lượt thử cộng backoff, ít nhất một ngày) bị job dọn mỗi giờ
//!   đánh dấu `scan_failed` với lý do rõ, và quét lại được ngay cả khi còn `pending_scan` quá hạn.

// Quét lại hàng loạt theo trạng thái.
pub(crate) mod bulk;
mod clamd;
pub(crate) mod http;
pub(crate) mod merge;

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::storage::Storage as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) use clamd::Clamd;

use crate::entity::{
    FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED,
};
use crate::events;
use crate::permissions::FILES_MANAGE;
use crate::service::{FileRecord, FileService, details, file_not_found};
use crate::uploads::cleanup::{Swept, open_to_sweep};

/// Job quét một file.
pub(crate) const SCAN_FILE: &str = "files.scan_file";
/// Độ dài tối đa của `scan_threat` (cột `VARCHAR(255)`), theo ký tự.
const THREAT_MAX: usize = 255;

// Máy quét là hợp đồng công khai (`api::Scanner`): module khác cắm vào; clamd dựng sẵn và máy quét giả của test cài
// cùng trait đó. `Verdict` là tên ngắn dùng trong module.
pub(crate) use crate::api::{ScanError, ScanVerdict as Verdict, Scanner};

/// Máy quét dùng: máy quét module khác cắm vào (`plugged`) nếu có, không thì clamd dựng sẵn nếu cấu hình, không thì
/// `None` (không quét). Có cả hai là lỗi khởi động: không đoán người cài muốn cái nào.
pub(crate) fn choose_scanner(
    plugged: Option<Arc<dyn Scanner>>,
    config: &crate::config::ScanConfig,
) -> Result<Option<Arc<dyn Scanner>>, Error> {
    match (plugged, &config.clamd) {
        (Some(plugged), Some(_)) => Err(Error::internal(format!(
            "a module provides a virus scanner ({}) and AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS is set too; \
             unset AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS, or leave the scanner module out of AUTOXIDE_MODULES",
            plugged.describe()
        ))),
        (Some(plugged), None) => Ok(Some(plugged)),
        (None, Some(address)) => Ok(Some(Arc::new(Clamd { address: address.clone() }))),
        (None, None) => Ok(None),
    }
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
        self.enqueue_scan(transaction, tenant, file.id, scan_id).await
    }

    /// Đẩy job của lần quét `scan_id`: nội dung file `file`, hay bản giữ của nó khi dòng file đã mất (`evidence/scan.rs`). Một job cho mỗi lần
    /// yêu cầu quét, nên lần yêu cầu mới không bao giờ bị job của lần cũ, còn chờ hay đang chạy, chiếm chỗ.
    pub(crate) async fn enqueue_scan(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: Uuid,
        scan_id: Uuid,
    ) -> Result<(), Error> {
        let options = EnqueueOptions::default()
            .unique_while_pending(format!("scan:{scan_id}"))
            .max_attempts(SCAN_ATTEMPTS);
        let job = ScanFileJob { file_id: file, scan_id };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    /// Thân job [`SCAN_FILE`]: quét file `id` nếu nó còn chờ đúng lần quét `scan_id`; file đã bị xoá hẳn thì quét bản giữ làm chứng cứ,
    /// nếu có. `Err`: thử lại sau.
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
                "this server has no virus scanner (no scanner module, AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS unset)",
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
        let stored = match &file {
            // Job quét chứng cứ xếp khi file chưa có ở khách này, nay file đã sang; hay chỉ là job cũ của file (không còn gì chờ).
            Some(file) if !current(file) => {
                return self.settle_waiting(tenant, id, Timestamp::now()).await.map(drop);
            }
            Some(file) if !crate::stored::is_erased(file) => {
                let stored = self.store(tenant).get(&file.storage_key()).await?;
                stored.ok_or_else(|| {
                    Error::internal(format!("the content of file {id} is missing from storage"))
                })?
            }
            // Đã mất, hay đang bị xoá hẳn (nội dung có thể đã mất trước dòng).
            _ => match self.held_content(tenant, id).await? {
                Some(stored) => stored,
                None => return Ok(()),
            },
        };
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
        self.record_verdict(tenant, id, scan_id, verdict).await
    }

    /// Ghi kết quả lần quét `scan_id` của file `id`, chỉ khi file còn chờ đúng lần quét đó; file nhiễm kèm event
    /// `files.file_infected`. File đã bị xoá hẳn thì kết quả là của bản giữ làm chứng cứ.
    async fn record_verdict(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        scan_id: Uuid,
        verdict: Verdict,
    ) -> Result<(), Error> {
        let (status, threat) = match &verdict {
            Verdict::Clean => (SCAN_CLEAN, None),
            Verdict::Infected(name) => (SCAN_INFECTED, Some(threat_name(name))),
        };
        let transaction = tenant.db().begin_write().await?;
        // Dòng sau khi ghi, không phải bản đọc trước lúc quét: trong lúc quét file có thể vừa được đánh dấu xoá hẳn theo tài khoản.
        let mut updated = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::SCAN_STATUS, status.to_owned())
            .set(FileRow::SCAN_THREAT, threat.clone())
            .set(FileRow::SCANNED_AT, Some(Timestamp::now()))
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id))
            .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
            .filter(FileRow::SCAN_ID.eq(Some(scan_id)))
            .returning()
            .await?;
        let Some(file) = updated.pop() else {
            // Quét lại chen giữa thì kết quả này cũ; file đã bị xoá hẳn thì không.
            crate::evidence::scanned_alone(&transaction, id, scan_id, status).await?;
            return transaction.commit().await;
        };
        crate::evidence::record_scan(&transaction, file.id, status).await?;
        if let Some(threat) = threat {
            // Cách ly: link chia sẻ của file chết cùng lúc.
            self.close_public_access_of(&transaction, file.id).await?;
            if !crate::stored::is_erased(&file) {
                let event = events::FileInfected {
                    file_id: file.id,
                    file: details(&file),
                    threat: threat.clone(),
                };
                let subject = events::file_subject(file.id);
                record(&self.outbox, &transaction, tenant, subject, &event).await?;
            }
            transaction.commit().await?;
            tracing::warn!(file_id = %file.id, threat, "virus found; file quarantined");
            metrics::counter!("files_scans_total", "result" => "infected").increment(1);
            return Ok(());
        }
        // Sạch: tải được từ giờ, dựng ảnh thu nhỏ (cùng transaction: có kết quả thì có job).
        self.queue_variants(&transaction, tenant, &file).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %file.id, "virus scan clean");
        metrics::counter!("files_scans_total", "result" => "clean").increment(1);
        Ok(())
    }

    /// File `id` còn chờ đúng lần quét `scan_id` thì thành `scan_failed` với lý do `reason`, kèm event
    /// `files.scan_failed`. Mọi đường quét hỏng hẳn đi qua đây: hết lượt thử, máy quét từ chối file, chờ quá hạn.
    pub(crate) async fn mark_scan_failed(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        scan_id: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let failed = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::SCAN_STATUS, SCAN_FAILED.to_owned())
            .set(FileRow::SCAN_THREAT, Some(threat_name(reason)))
            .set(FileRow::SCANNED_AT, Some(Timestamp::now()))
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id))
            .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
            .filter(FileRow::SCAN_ID.eq(Some(scan_id)))
            .exec()
            .await?;
        if failed == 0 {
            // Quét lại chen giữa thì kết quả này cũ, không báo gì; file đã bị xoá hẳn thì chỉ còn chứng cứ nhận nó.
            crate::evidence::scanned_alone(&transaction, id, scan_id, SCAN_FAILED).await?;
            return transaction.commit().await;
        }
        crate::evidence::record_scan(&transaction, id, SCAN_FAILED).await?;
        let event = events::ScanFailed { file_id: id };
        record(&self.outbox, &transaction, tenant, events::file_subject(id), &event).await?;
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
        self.ensure_scanner()?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: hai lệnh quét lại cùng lúc không tạo hai lần quét.
        let locked =
            transaction.find::<FileRow>().for_update().filter(FileRow::ID.eq(id)).one().await?;
        let Some(locked) = locked else {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        };
        // Đang chờ một lần quét (job của nó còn đó, có thể đang chờ thử lại theo backoff): không tạo lần mới — một
        // job cho mỗi file, kết quả của nó không bị lần khác đè. Trừ khi lần chờ đã quá hạn: job của nó đã mất
        // (tiến trình chết đúng trước khi kịp đánh dấu `scan_failed`), lần mới thay nó; job cũ có quay lại cũng chỉ
        // ghi được kết quả cho mã quét cũ, không trúng dòng nào.
        if locked.scan_status == SCAN_PENDING
            && locked.scan_id.is_some_and(|scan_id| !self.scan_overdue(scan_id, Timestamp::now()))
        {
            transaction.rollback().await?;
            return Ok(locked);
        }
        let Some(file) = self.scan_again(&transaction, tenant, id).await? else {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        };
        transaction.commit().await?;
        tracing::info!(file_id = %id, "virus scan requested again");
        Ok(file)
    }

    /// Trong `transaction`: file `id` (kể cả trong thùng rác) về `pending_scan` với một lần quét mới, và job của nó. `None`: không có file.
    pub(crate) async fn scan_again(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<FileRow>, Error> {
        self.scan_again_if(transaction, tenant, id, Cond::all()).await
    }

    /// Như [`scan_again`](Self::scan_again), chỉ khi dòng file còn khớp `which`. Chứng cứ chưa rõ kết quả của file chờ cùng lần quét mới: file
    /// có mất trước khi quét xong thì kết quả của lần này, không phải lần cũ, vẫn tới được nó.
    pub(crate) async fn scan_again_if(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
        which: Cond<FileRow>,
    ) -> Result<Option<FileRow>, Error> {
        let scan_id = Uuid::now_v7();
        let updated = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::SCAN_STATUS, SCAN_PENDING.to_owned())
            .set(FileRow::SCAN_THREAT, None::<String>)
            .set(FileRow::SCANNED_AT, None::<Timestamp>)
            .set(FileRow::SCAN_ID, Some(scan_id))
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id))
            .filter(which)
            .returning()
            .await?;
        let Some(file) = updated.into_iter().next() else { return Ok(None) };
        crate::evidence::await_scan(transaction, id, scan_id).await?;
        self.queue_scan(transaction, tenant, &file).await?;
        Ok(Some(file))
    }

    /// Lâu nhất một lần quét chờ được, tính từ lúc xin quét: mọi lượt thử của job (mỗi lượt tới hạn quét cộng một phút
    /// ghi kết quả) cộng thời gian chờ thử lại, và không dưới một ngày (máy chủ dừng vài giờ không làm file nào hỏng).
    pub(crate) fn scan_deadline(&self) -> Duration {
        let per_attempt = self
            .scanning
            .as_ref()
            .map_or(std::time::Duration::from_secs(300), |scanning| scanning.timeout)
            + std::time::Duration::from_secs(60);
        let work = Duration::from_std(per_attempt * SCAN_ATTEMPTS.unsigned_abs())
            + Duration::from_hours(2);
        work.max(Duration::from_hours(24))
    }

    /// Lần quét `scan_id` (UUIDv7, mang lúc xin quét) đã chờ quá [`scan_deadline`](Self::scan_deadline) lúc `now`.
    pub(crate) fn scan_overdue(&self, scan_id: Uuid, now: Timestamp) -> bool {
        requested_at(scan_id).is_some_and(|requested| requested + self.scan_deadline() < now)
    }

    /// File chờ quét quá hạn trên database của `sweep` (mọi khách) thành `scan_failed` với lý do rõ: job quét của nó
    /// đã mất (tiến trình chết đúng trước khi kịp đánh dấu), file không kẹt `pending_scan` mãi — người có
    /// `files.manage` quét lại. Trả số file đã đánh dấu.
    pub(crate) async fn sweep_stale_scans(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Swept, Error> {
        let bound = v7_bound(now - self.scan_deadline());
        let mut swept = Swept::default();
        let mut after: Option<Uuid> = None;
        let read = sweep.read_latest();
        loop {
            let mut page = read
                .find::<FileRow>()
                .with_deleted()
                .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
                .filter(FileRow::SCAN_ID.lt(Some(bound)));
            if let Some(after) = after {
                page = page.filter(FileRow::SCAN_ID.gt(Some(after)));
            }
            // tenant-scope: job dọn quét file chờ quét quá hạn của mọi khách trên database này.
            let stale: Vec<(TenantKey, Uuid, Option<Uuid>)> = page
                .order_asc(FileRow::SCAN_ID)
                .select((FileRow::TENANT_ID, FileRow::ID, FileRow::SCAN_ID))
                .limit(STALE_BATCH)
                .all()
                .await?;
            let full = stale.len() as u64 == STALE_BATCH;
            for (tenant_id, id, scan_id) in stale {
                let Some(scan_id) = scan_id else { continue };
                after = Some(scan_id);
                let tenant_id = TenantId::from_uuid(tenant_id.as_uuid());
                // Một file lỗi (database của khách bận) không chặn file khác: lần chạy sau thử lại.
                let failed = async {
                    let Some(tenant) = open_to_sweep(tenants, tenant_id).await? else {
                        return Ok(false);
                    };
                    self.mark_scan_failed(&tenant, id, scan_id, STALE_REASON).await?;
                    tracing::warn!(file_id = %id, "virus scan did not finish in time; marked scan_failed");
                    Ok(true)
                };
                if let Err(error) = swept.count(failed.await) {
                    tracing::warn!(file_id = %id, error = %error, "cannot mark a stuck virus scan as failed");
                }
            }
            if !full {
                return Ok(swept);
            }
        }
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

/// Số lượt chạy của một job quét (máy quét lỗi / chậm thì thử lại với backoff), như `AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS`
/// nói.
const SCAN_ATTEMPTS: i32 = 10;
/// Lý do ghi vào file chờ quét quá hạn.
const STALE_REASON: &str =
    "the virus scan did not finish in time (the server may have stopped during it); scan it again";
/// Số file đọc mỗi lượt khi dọn file chờ quét quá hạn.
const STALE_BATCH: u64 = 100;

/// Lúc xin lần quét `scan_id`: 48 bit đầu của UUIDv7 là mili giây Unix.
fn requested_at(scan_id: Uuid) -> Option<Timestamp> {
    let millis = i64::try_from(scan_id.as_u128() >> 80).ok()?;
    Timestamp::from_unix_millis(millis)
}

/// UUIDv7 nhỏ nhất sinh lúc `at`: mọi mã quét xin trước `at` nhỏ hơn nó (so theo byte, như index của hai database).
pub(crate) fn v7_bound(at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis().max(0)).unwrap_or(0);
    Uuid::from_u128(u128::from(millis & 0xFFFF_FFFF_FFFF) << 80)
}

/// Ghi event `event` trong `transaction`; người làm là hệ thống (job quét).
async fn record<E: autoxide_kernel::event::Event>(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    subject: Option<String>,
    event: &E,
) -> Result<(), Error> {
    outbox.record(transaction, tenant, Actor::system(), subject, event).await
}

/// Gộp khách (`merge.rs`): một bản của file `id` đã bị báo nhiễm, nên file ở đây (nếu còn dòng) vào khu cách ly, thôi công khai, và mọi bản
/// giữ làm chứng cứ bị chặn. Không event: đây không phải một lần quét; người quản lý thấy file ở khu cách ly. File đã bị báo nhiễm sẵn thì giữ
/// kết quả của nó, chỉ thu hồi link vừa sang.
async fn quarantine(
    transaction: &TenantTx,
    id: Uuid,
    threat: Option<String>,
    scanned_at: Option<Timestamp>,
) -> Result<(), Error> {
    transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::SCAN_STATUS, SCAN_INFECTED.to_owned())
        .set(FileRow::SCAN_THREAT, Some(threat.unwrap_or_else(|| FOUND_IN_COPY.to_owned())))
        .set(FileRow::SCANNED_AT, scanned_at)
        .set(FileRow::SCAN_ID, None)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(FileRow::ID.eq(id))
        .filter(FileRow::SCAN_STATUS.ne(SCAN_INFECTED.to_owned()))
        .exec()
        .await?;
    crate::share::close_public_access(transaction, id).await?;
    crate::evidence::record_scan(transaction, id, SCAN_INFECTED).await
}

/// `scan_threat` của file bị cách ly vì một bản giữ của nó: bản giữ không nhớ tên virus.
const FOUND_IN_COPY: &str = "found in a copy of this file held as evidence";

/// Tên mẫu / lý do, cắt cho vừa cột.
fn threat_name(name: &str) -> String {
    name.chars().take(THREAT_MAX).collect()
}

/// File `file` có được tải xuống không: chỉ `clean` (đã quét sạch) và `unscanned` (không có máy quét lúc tải lên).
pub(crate) fn ensure_downloadable(file: &FileRow) -> Result<(), Error> {
    ensure_cleared(file.id, &file.scan_status)
}

/// Như [`ensure_downloadable`], cho nội dung mang kết quả quét `status` của file `id`.
pub(crate) fn ensure_cleared(id: Uuid, status: &str) -> Result<(), Error> {
    match status {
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
    if file.scan_status != SCAN_INFECTED {
        return Ok(());
    }
    principal.ask(|who| {
        if who.has(&FILES_MANAGE) {
            return Ok(());
        }
        Err(Error::conflict(
            "files.quarantined",
            "File `{id}` contains a virus and is quarantined: only someone with `files.manage` can delete it.",
        )
        .with_param("id", file.id))
    })?;
    // Cả file của chính mình: xoá được là nhờ `files.manage`, nên cũng phải xác nhận lại khi quyền đó nhạy cảm.
    principal.require(&FILES_MANAGE)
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

/// Hạn chờ PING của bước kiểm.
const PING_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Bước kiểm của `autoxide doctor`: máy quét trả lời PING.
pub(crate) struct ScannerProbe {
    pub scanner: Arc<dyn Scanner>,
}

#[autoxide_kernel::async_trait]
impl Probe for ScannerProbe {
    async fn probe(&self) -> Finding {
        // Hạn riêng cho PING: máy quét treo không được làm `autoxide doctor` treo theo.
        let answer = tokio::time::timeout(PING_LIMIT, self.scanner.ping())
            .await
            .unwrap_or_else(|_| Err(Error::internal("no answer within 10 seconds")));
        match answer {
            Ok(()) => Finding::ok(format!("The virus scanner ({}) answers.", self.scanner.describe())),
            Err(error) => Finding::failed(format!(
                "the virus scanner ({}) does not answer: {error}",
                self.scanner.describe()
            ))
            .with_hint(
                "Start the scanner (clamd: TCPSocket enabled, AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS right; a scanner \
                 module: its own settings). Until it answers, new files cannot be downloaded.",
            ),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod http_tests;

#[cfg(test)]
mod plugged_tests;
