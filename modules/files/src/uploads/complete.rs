//! Hoàn tất một lượt tải lên (xem đầu `uploads.rs`).
//!
//! - Request (`complete_upload`): kiểm nội dung đã tới đủ (phần trên máy chủ: dòng phần; S3: `HEAD` object tạm hay
//!   `ListParts`) — thiếu thì `files.upload_incomplete`, phần sai cỡ thì `files.part_mismatch` (lượt vẫn `pending`:
//!   gửi lại rồi hoàn tất lại). Đủ thì một transaction khoá dòng lượt, đổi `pending` → `completing` và đẩy job
//!   [`COMPLETE_UPLOAD`] — chỉ một lệnh nhận việc; lệnh khác (gọi lại, chồng nhau) chỉ trả trạng thái. Lượt một phần
//!   được làm ngay trong request (có giới hạn [`INLINE_LIMIT`]), job hẹn chạy sau [`INLINE_GRACE`] chỉ làm nếu request
//!   chết giữa chừng; lượt nhiều phần do job làm ngay.
//! - Việc (`finish`, chạy lại được): S3 nhiều phần thì ghép (`CompleteMultipartUpload`); đọc nội dung tạm (phần theo
//!   thứ tự, hay object tạm) và chép sang chỗ cuối `files/<id>`, vừa chép vừa đo cỡ (dừng khi vượt cỡ khai), băm và đọc
//!   loại thật (`sniff.rs`) — chỗ cuối chỉ nhận đúng những byte vừa kiểm. Sai cỡ / SHA-256 / loại thì lượt thành
//!   `failed` (nội dung tạm và chỗ cuối bị xoá, trả chỗ giữ). Đạt thì một transaction khoá dòng lượt: còn
//!   `completing` thì tạo `files_file` (ID = ID lượt, loại thật) + event `files.file_uploaded` + job quét virus, đánh
//!   dấu lượt `completed`, xoá dòng phần, đẩy job xoá nội dung tạm; rồi xác nhận chỗ giữ trong hạn mức.
//! - Lỗi nơi lưu: job trả lỗi, hàng đợi thử lại với backoff; hết lượt thử (`gave_up`) thì `failed`. Tiến trình chết
//!   đúng trước `gave_up`: lượt quá [`COMPLETION_DEADLINE`] mà vẫn `completing` thì job dọn mỗi giờ đánh dấu `failed`
//!   — không bao giờ kẹt.

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage, UploadedPart};
use futures_util::{StreamExt as _, TryStreamExt as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::receive::forget;
use super::{
    UploadState, as_i64, as_u64, hex, part_length, part_mismatch, staging_key, upload_expired,
    upload_failed, upload_incomplete, upload_mismatch,
};
use crate::entity::{
    FileRow, PartRow, TARGET_SERVER, UPLOAD_COMPLETED, UPLOAD_COMPLETING, UPLOAD_FAILED,
    UPLOAD_PENDING, UploadRow, part_key,
};
use crate::events;
use crate::service::{FileService, details};
use crate::sniff::{Refusal, Sniffer};

/// Job hoàn tất một lượt.
pub(crate) const COMPLETE_UPLOAD: &str = "files.complete_upload";
/// Thời gian tối đa từ lúc nhận việc tới lúc phải xong (gồm mọi lượt thử lại của job).
pub(crate) const COMPLETION_DEADLINE: Duration = Duration::from_hours(48);
/// Lượt một phần được hoàn tất ngay trong request, tối đa chừng này — dưới hạn request mặc định
/// (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, 30), để client nhận `202` rõ ràng thay vì `503`; quá thì job làm tiếp.
const INLINE_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
/// Job dự phòng của lượt hoàn tất trong request chạy sau chừng này — sau khi request chắc chắn đã dừng (dài hơn
/// [`INLINE_LIMIT`]), nên hai bên không bao giờ cùng ghi chỗ cuối.
const INLINE_GRACE: Duration = Duration::from_mins(2);
/// Mã lỗi ghi vào lượt khi việc hoàn tất hỏng hẳn vì nơi lưu.
pub(crate) const FAILED_CODE: &str = "files.upload_failed";

/// Nội dung job [`COMPLETE_UPLOAD`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CompleteUploadJob {
    pub upload_id: Uuid,
    /// Lệnh hoàn tất tới qua MCP (`Principal::via_mcp`); job xếp trước khi có trường này: không.
    #[serde(default)]
    pub via_mcp: bool,
}

impl Job for CompleteUploadJob {
    const KIND: &'static str = COMPLETE_UPLOAD;
}

/// Kết quả của một lần làm việc hoàn tất.
#[derive(Debug)]
pub(crate) enum Finished {
    /// Xong (hay không còn gì để làm).
    Done,
    /// Nội dung không nhận được: lượt đã thành `failed` với lỗi này.
    Refused(Error),
}

impl FileService {
    /// Hoàn tất lượt `id`. `files.upload` (lượt của mình) hay `files.manage`. Trả lượt như đang có: `completed` kèm
    /// file, hay `completing` (job đang làm).
    pub(crate) async fn complete_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadState, Error> {
        let upload = self.visible_upload(tenant, principal, id).await?;
        match upload.status.as_str() {
            UPLOAD_COMPLETED | UPLOAD_COMPLETING => {
                return self.state_of(tenant, principal, upload).await;
            }
            UPLOAD_FAILED => return Err(upload_failed(&upload)),
            _ => {}
        }
        if Timestamp::now() > upload.expires_at {
            return Err(upload_expired(id));
        }
        if upload.target != TARGET_SERVER {
            self.check_stored(tenant, &upload).await?;
        }
        let single = upload.part_count == 1;
        let via_mcp = principal.via_mcp();
        if self.claim(tenant, id, single, via_mcp).await? && single {
            match tokio::time::timeout(INLINE_LIMIT, self.finish(tenant, id, via_mcp)).await {
                Ok(Ok(Finished::Done)) => {}
                Ok(Ok(Finished::Refused(error))) => return Err(error),
                // Lỗi tạm (nơi lưu): job dự phòng làm lại sau; client theo dõi lượt.
                Ok(Err(error)) => {
                    tracing::warn!(upload_id = %id, error = %error, "completing an upload failed; the job retries");
                }
                Err(_) => {
                    tracing::warn!(upload_id = %id, "completing an upload takes long; the job takes over")
                }
            }
        }
        let upload = self.visible_upload(tenant, principal, id).await?;
        if upload.status == UPLOAD_FAILED {
            return Err(upload_failed(&upload));
        }
        self.state_of(tenant, principal, upload).await
    }

    /// Nội dung gửi thẳng lên nơi lưu đã tới đủ và đúng cỡ (ngoài transaction: gọi mạng).
    async fn check_stored(&self, tenant: &TenantContext, upload: &UploadRow) -> Result<(), Error> {
        let store = self.store(tenant);
        let staging = staging_key(upload)?;
        let count = as_u64(upload.part_count);
        let Some(multipart_id) = &upload.multipart_id else {
            let head = store.head(staging).await?;
            let size = head.ok_or_else(|| upload_incomplete(upload.id, 1, 1))?.size;
            if size != as_u64(upload.size) {
                let detail = format!("it is {size} bytes, not {}", upload.size);
                return Err(part_mismatch(1, &detail));
            }
            return Ok(());
        };
        let parts = store.list_upload_parts(staging, multipart_id).await?.ok_or_else(|| {
            Error::internal(format!("the multipart upload of {} is gone", upload.id))
        })?;
        check_parts(upload, &parts, count)
    }

    /// Transaction khoá dòng lượt: còn `pending`, chưa hết hạn (và với lượt gửi về máy chủ: đủ phần) thì đổi sang
    /// `completing` và đẩy job. `false`: lệnh khác đã nhận việc trước.
    async fn claim(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        single: bool,
        via_mcp: bool,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<UploadRow>().for_update().filter(UploadRow::ID.eq(id)).one().await?;
        let Some(upload) = locked else {
            transaction.rollback().await?;
            return Err(super::upload_not_found(id));
        };
        let problem = if upload.status != UPLOAD_PENDING {
            None
        } else if Timestamp::now() > upload.expires_at {
            Some(upload_expired(id))
        } else if upload.target == TARGET_SERVER {
            missing_parts(&transaction, &upload).await?
        } else {
            None
        };
        if upload.status != UPLOAD_PENDING || problem.is_some() {
            transaction.rollback().await?;
            return problem.map_or(Ok(false), Err);
        }
        transaction
            .update::<UploadRow>()
            .set(UploadRow::STATUS, UPLOAD_COMPLETING.to_owned())
            // Hạn hoàn tất: job (kể cả các lượt thử lại) xong trước đó rất lâu.
            .set(UploadRow::EXPIRES_AT, Timestamp::now() + COMPLETION_DEADLINE)
            .filter(UploadRow::ID.eq(id))
            .exec()
            .await?;
        let mut options = EnqueueOptions::default().unique_while_pending(format!("complete:{id}"));
        if single {
            options = options.run_at(Timestamp::now() + INLINE_GRACE);
        }
        self.jobs
            .enqueue(&transaction, tenant, &CompleteUploadJob { upload_id: id, via_mcp }, options)
            .await?;
        transaction.commit().await?;
        tracing::info!(upload_id = %id, "upload completing");
        Ok(true)
    }

    /// Việc hoàn tất lượt `id` (xem đầu file); `via_mcp`: lệnh hoàn tất tới qua MCP, ghi vào event. Chạy lại được. `Err`: lỗi tạm, thử lại sau.
    pub(crate) async fn finish(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        via_mcp: bool,
    ) -> Result<Finished, Error> {
        let found = tenant
            .db()
            .read_latest()
            .find::<UploadRow>()
            .filter(UploadRow::ID.eq(id))
            .one()
            .await?;
        // Đã xong (lần chạy trước commit rồi mới chết), hỏng, bị xoá cùng tài khoản: không còn gì để làm.
        let Some(upload) = found.filter(|upload| upload.status == UPLOAD_COMPLETING) else {
            return Ok(Finished::Done);
        };
        let store = Arc::new(self.store(tenant));
        let source = match self.source(tenant, &store, &upload).await? {
            Ok(source) => source,
            Err(refusal) => return self.refuse(tenant, &store, id, refusal).await,
        };
        let size = as_u64(upload.size);
        let final_key = crate::entity::storage_key(id);
        let copied = copy_checked(&store, source, &final_key, size).await;
        let (written, copied_size, sha256, sniffer) = copied;
        if let Err(error) = written
            && copied_size <= size
        {
            // Lỗi nơi lưu (hay phần mất): hàng đợi thử lại; hết lượt thì `gave_up`.
            self.forget_unsaved(tenant, &store, id).await;
            return Err(error);
        }
        let wrong_sha = upload.sha256.as_deref().filter(|declared| *declared != sha256);
        let refusal = if copied_size > size {
            Some(upload_mismatch(&format!("it is more than {size} bytes")))
        } else if copied_size < size {
            Some(upload_mismatch(&format!("it is {copied_size} bytes, not {size}")))
        } else {
            wrong_sha.map(|declared| {
                upload_mismatch(&format!("its SHA-256 is {sha256}, not {declared}"))
            })
        };
        if let Some(refusal) = refusal {
            return self.refuse(tenant, &store, id, refusal).await;
        }
        let limits = self.limits_for(tenant).await?;
        let content_type = match sniffer.judge(&upload.content_type, &limits) {
            Ok(content_type) => content_type,
            Err(refusal) => return self.refuse(tenant, &store, id, type_refused(refusal)).await,
        };

        let created = Timestamp::now();
        let mut file = FileRow {
            deleted_at: None,
            deleted_by: None,
            published_at: None,
            withheld_at: None,
            width: None,
            height: None,
            expires_at: None,
            measured: None,
            measure_again_at: None,
            alt_text: None,
            labels: None,
            id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: upload.owner_id,
            name: upload.name.clone(),
            content_type,
            size: as_i64(size)?,
            sha256,
            created_at: created,
            updated_at: created,
            search_text: autoxide_kernel::search::word_key(&upload.name),
            scan_status: self.initial_scan_status(),
            scan_threat: None,
            scanned_at: None,
            scan_id: self.initial_scan_id(),
        };
        self.measure_new(tenant, &mut file).await;
        if !self.save_file(tenant, &upload, &file, via_mcp).await? {
            // Lượt đã đổi (bị xoá cùng tài khoản): không để lại nội dung không ai trỏ tới.
            self.forget_unsaved(tenant, &store, id).await;
            return Ok(Finished::Done);
        }
        // Nội dung tạm không còn cần: xoá ngay để nơi lưu (và bản backup) không giữ hai bản; hỏng thì job xoá nội dung
        // đã đẩy cùng transaction làm lại.
        if let Err(error) = super::cleanup::remove_content(&store, id, None).await {
            tracing::warn!(upload_id = %id, error = %error, "cannot remove temporary upload content yet");
        }
        // Chỗ trong hạn mức đã xác nhận lúc bắt đầu lượt (`uploads.rs`): file giữ nguyên chỗ đó.
        tracing::info!(file_id = %id, size, "upload completed");
        metrics::counter!("files_uploaded_total").increment(1);
        Ok(Finished::Done)
    }

    /// Nội dung tạm của `upload` thành một luồng, theo thứ tự. `Ok(Err(…))`: nội dung không hoàn tất được (lượt hỏng).
    async fn source(
        &self,
        tenant: &TenantContext,
        store: &Arc<TenantStorage>,
        upload: &UploadRow,
    ) -> Result<Result<ByteStream, Error>, Error> {
        let id = upload.id;
        let count = as_u64(upload.part_count);
        if upload.target == TARGET_SERVER {
            let parts = tenant
                .db()
                .read_latest()
                .find::<PartRow>()
                .filter(PartRow::UPLOAD_ID.eq(id))
                .order_asc(PartRow::NUMBER)
                .all()
                .await?;
            if parts.len() as u64 != count {
                // Không xảy ra (đủ phần mới sang `completing`, rồi phần đứng yên); phòng hờ.
                return Ok(Err(upload_incomplete(id, count - parts.len() as u64, 1)));
            }
            return Ok(Ok(join_parts(store.clone(), id, &parts)));
        }
        let staging = staging_key(upload)?;
        if let Some(multipart_id) = &upload.multipart_id {
            // `None`: lần chạy trước đã ghép xong (multipart upload không còn) — object tạm đã có.
            if let Some(parts) = store.list_upload_parts(staging, multipart_id).await? {
                // Link phần còn hạn: client có thể vừa gửi lại một phần sai cỡ sau khi hoàn tất.
                if let Err(refusal) = check_parts(upload, &parts, count) {
                    return Ok(Err(refusal));
                }
                store.complete_multipart_upload(staging, multipart_id, &parts).await?;
            }
        }
        let stored = store.get(staging).await?.ok_or_else(|| {
            Error::internal(format!("the uploaded content of {id} is missing from storage"))
        })?;
        Ok(Ok(stored.content))
    }

    /// Lượt `id` không nhận được nội dung: thành `failed` với lỗi `refusal`, bỏ chỗ cuối đã chép.
    async fn refuse(
        &self,
        tenant: &TenantContext,
        store: &TenantStorage,
        id: Uuid,
        refusal: Error,
    ) -> Result<Finished, Error> {
        self.forget_unsaved(tenant, store, id).await;
        self.fail_upload(tenant, id, refusal.code()).await?;
        tracing::info!(upload_id = %id, error = %refusal, "upload refused");
        metrics::counter!("files_uploads_refused_total").increment(1);
        Ok(Finished::Refused(refusal))
    }

    /// Một transaction khoá dòng lượt: còn `completing` thì tạo bản ghi `file` (+ event, job quét), đánh dấu lượt xong,
    /// xoá dòng phần, đẩy job xoá nội dung tạm. `false`: lượt không còn `completing`.
    async fn save_file(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        file: &FileRow,
        via_mcp: bool,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<UploadRow>()
            .for_update()
            .filter(UploadRow::ID.eq(upload.id))
            .one()
            .await?;
        if !locked.is_some_and(|locked| locked.status == UPLOAD_COMPLETING) {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.insert(file.clone()).exec().await?;
        self.queue_scan(&transaction, tenant, file).await?;
        // Không quét: file tải được ngay, dựng ảnh thu nhỏ luôn (có quét thì đợi kết quả sạch, `scan.rs`).
        if crate::scan::ensure_downloadable(file).is_ok() {
            self.queue_variants(&transaction, tenant, file).await?;
        }
        let completed_at = Timestamp::now();
        transaction
            .update::<UploadRow>()
            .set(UploadRow::STATUS, UPLOAD_COMPLETED.to_owned())
            .set(UploadRow::FILE_ID, Some(file.id))
            .set(UploadRow::COMPLETED_AT, Some(completed_at))
            // Từ đây `expires_at` là mốc giữ dòng (gọi lại trả cùng file) trước khi job dọn xoá nó.
            .set(UploadRow::EXPIRES_AT, completed_at)
            .filter(UploadRow::ID.eq(upload.id))
            .exec()
            .await?;
        transaction.delete::<PartRow>().filter(PartRow::UPLOAD_ID.eq(upload.id)).exec().await?;
        self.remove_content_later(&transaction, tenant, upload).await?;
        let event = events::FileUploaded(Change::created(details(file)));
        // Người làm là người bắt đầu lượt (job có thể chạy thay họ).
        let mut actor = Actor::user(upload.owner_id);
        actor.via_mcp = via_mcp;
        let subject = events::file_subject(file.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Lượt `id` còn `pending` / `completing` thành `failed` với lỗi `code`: xoá dòng phần, đẩy job xoá nội dung tạm,
    /// trả chỗ giữ. `false`: lượt đã kết thúc trước đó.
    pub(crate) async fn fail_upload(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<UploadRow>().for_update().filter(UploadRow::ID.eq(id)).one().await?;
        let Some(upload) = locked
            .filter(|upload| matches!(upload.status.as_str(), UPLOAD_PENDING | UPLOAD_COMPLETING))
        else {
            transaction.rollback().await?;
            return Ok(false);
        };
        mark_failed(&transaction, id, code).await?;
        transaction.delete::<PartRow>().filter(PartRow::UPLOAD_ID.eq(id)).exec().await?;
        self.remove_content_later(&transaction, tenant, &upload).await?;
        transaction.commit().await?;
        self.release_hold(tenant, id).await;
        Ok(true)
    }

    /// Xoá nội dung `files/<id>` chép dở — chỉ khi chưa có bản ghi file nào trỏ tới nó (kể cả file trong thùng rác).
    async fn forget_unsaved(&self, tenant: &TenantContext, store: &TenantStorage, id: Uuid) {
        let latest = tenant.db().read_latest();
        let saved = latest.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await;
        if matches!(saved, Ok(None)) {
            forget(store, &crate::entity::storage_key(id)).await;
        }
    }
}

/// Trong `transaction` (đã khoá dòng lượt): lượt `id` thành `failed` với lỗi `code`.
async fn mark_failed(transaction: &TenantTx, id: Uuid, code: &str) -> Result<(), Error> {
    transaction
        .update::<UploadRow>()
        .set(UploadRow::STATUS, UPLOAD_FAILED.to_owned())
        .set(UploadRow::ERROR, Some(code.to_owned()))
        // Từ đây `expires_at` là mốc giữ dòng (xem lỗi) trước khi job dọn xoá nó.
        .set(UploadRow::EXPIRES_AT, Timestamp::now())
        .filter(UploadRow::ID.eq(id))
        .exec()
        .await
        .map(drop)
}

/// Phần còn thiếu của lượt gửi về máy chủ `upload`, đọc trong `transaction`: lỗi `files.upload_incomplete` nêu phần
/// thiếu đầu tiên; `None`: đủ.
async fn missing_parts(transaction: &TenantTx, upload: &UploadRow) -> Result<Option<Error>, Error> {
    let numbers: Vec<(i64,)> = transaction
        .find::<PartRow>()
        .filter(PartRow::UPLOAD_ID.eq(upload.id))
        .order_asc(PartRow::NUMBER)
        .select((PartRow::NUMBER,))
        .all()
        .await?;
    let count = as_u64(upload.part_count);
    if numbers.len() as u64 == count {
        return Ok(None);
    }
    let have: std::collections::BTreeSet<u64> =
        numbers.into_iter().map(|(number,)| as_u64(number)).collect();
    let first = (1..=count).find(|number| !have.contains(number)).unwrap_or(1);
    Ok(Some(upload_incomplete(upload.id, count - have.len() as u64, first)))
}

/// Các phần S3 đang giữ khớp lượt: đủ `count` phần, mỗi phần đúng cỡ.
fn check_parts(upload: &UploadRow, parts: &[UploadedPart], count: u64) -> Result<(), Error> {
    let by_number: std::collections::BTreeMap<u64, u64> =
        parts.iter().map(|part| (u64::from(part.number), part.size)).collect();
    let missing: Vec<u64> = (1..=count).filter(|number| !by_number.contains_key(number)).collect();
    if let Some(first) = missing.first() {
        return Err(upload_incomplete(upload.id, missing.len() as u64, *first));
    }
    for number in 1..=count {
        let (size, expected) = (by_number[&number], part_length(upload, number));
        if size != expected {
            return Err(part_mismatch(number, &format!("it is {size} bytes, not {expected}")));
        }
    }
    if by_number.len() as u64 != count {
        return Err(upload_mismatch(&format!("it has more than {count} parts")));
    }
    Ok(())
}

/// Lỗi của loại thật không nhận được.
pub(crate) fn type_refused(refusal: Refusal) -> Error {
    match refusal {
        Refusal::NotAllowed { real } => Error::new(
            ErrorKind::UnsupportedMediaType,
            "files.type_not_allowed",
            "Files of type `{type}` cannot be uploaded here (read from the content). The upload failed \
             and its content was removed.",
        )
        .with_param("type", real),
        Refusal::Mismatch { declared, real } => Error::new(
            ErrorKind::Validation,
            "files.type_mismatch",
            "The content is `{real}`, not the `{declared}` declared. The upload failed and its content \
             was removed; start a new upload with the right type.",
        )
        .with_param("declared", declared)
        .with_param("real", real),
    }
}

/// Nội dung các phần `parts` (đã theo số thứ tự) nối thành một luồng; mở từng phần khi tới lượt.
fn join_parts(store: Arc<TenantStorage>, upload: Uuid, parts: &[PartRow]) -> ByteStream {
    let keys: Vec<String> = parts.iter().map(|part| part_key(upload, part.id)).collect();
    futures_util::stream::iter(keys)
        .then(move |key| {
            let store = store.clone();
            async move {
                match store.get(&key).await? {
                    Some(stored) => Ok(stored.content),
                    None => Err(Error::internal(format!("upload part `{key}` is missing"))),
                }
            }
        })
        .try_flatten()
        .boxed()
}

/// Đo trong lúc chép: cỡ, bộ băm, loại thật.
struct Measure {
    size: u64,
    hasher: Sha256,
    sniffer: Sniffer,
}

/// Chép `content` vào `to`, vừa chép vừa đo cỡ, băm SHA-256 và đọc loại thật; dừng bằng lỗi khi vượt `limit` byte
/// (cỡ trả về khi đó lớn hơn `limit`): nơi lưu không kiểm cỡ không giữ được ta chép mãi. Trả kết quả ghi, cỡ đã đọc,
/// SHA-256 (hex) và bộ đọc loại.
async fn copy_checked(
    store: &TenantStorage,
    content: ByteStream,
    to: &str,
    limit: u64,
) -> (Result<(), Error>, u64, String, Sniffer) {
    // `Arc<Mutex<…>>`: closure của luồng bị `put` giữ (có thể chạy ở thread khác), còn ta đọc kết quả sau khi `put`
    // xong — hai chủ cùng một trạng thái nên phải chia sẻ có khoá, không mượn được như biến thường.
    let state =
        Arc::new(Mutex::new(Measure { size: 0, hasher: Sha256::new(), sniffer: Sniffer::new() }));
    let measured = state.clone();
    let tee = content
        .map(move |chunk| {
            let chunk = chunk?;
            let mut guard = measured.lock().map_err(|_| Error::internal("upload hash lock"))?;
            guard.size += chunk.len() as u64;
            if guard.size > limit {
                return Err(Error::internal("upload content is larger than declared"));
            }
            guard.hasher.update(&chunk);
            guard.sniffer.feed(&chunk);
            Ok(chunk)
        })
        .boxed();
    let written = store.put(to, tee).await.map(drop);
    let empty = Measure { size: 0, hasher: Sha256::new(), sniffer: Sniffer::new() };
    let measure = match state.lock() {
        Ok(mut guard) => std::mem::replace(&mut *guard, empty),
        Err(_) => {
            return (Err(Error::internal("upload hash lock")), 0, String::new(), Sniffer::new());
        }
    };
    (written, measure.size, hex(&measure.hasher.finalize()), measure.sniffer)
}

/// Chạy job [`COMPLETE_UPLOAD`].
pub(crate) struct CompleteUpload {
    pub service: Arc<FileService>,
}

impl CompleteUpload {
    fn target(job: &JobContext) -> Result<(&TenantContext, CompleteUploadJob), Error> {
        let payload: CompleteUploadJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a completion job without tenant"))?;
        Ok((tenant, payload))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for CompleteUpload {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (tenant, CompleteUploadJob { upload_id, via_mcp }) = Self::target(job)?;
        // Nội dung bị từ chối là kết quả cuối (lượt đã `failed`), không phải lỗi để thử lại.
        self.service.finish(tenant, upload_id, via_mcp).await.map(drop)
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Ok((tenant, CompleteUploadJob { upload_id: id, .. })) = Self::target(job) else {
            return;
        };
        tracing::warn!(upload_id = %id, error, "upload completion gave up");
        if let Err(error) = self.service.fail_upload(tenant, id, FAILED_CODE).await {
            // Lượt còn `completing`: job dọn mỗi giờ đánh dấu `failed` khi quá hạn hoàn tất.
            tracing::warn!(upload_id = %id, error = %error, "cannot mark an upload as failed");
        }
    }
}
