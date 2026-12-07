//! Tải file lớn thẳng lên S3 (bước 40 P4): cấp link ký sẵn, xác nhận, dọn lượt bỏ dở.
//! Khung chung (bảng `files_uploads`, đọc lại object) ở `autoxide_kernel::unstable::upload`; nơi lưu là ổ đĩa
//! thì không có link — client tải qua `POST /api/v1/files` như cũ.
//!
//! - Bắt đầu: kiểm tên, loại, cỡ, SHA-256 (mọi lỗi báo một lần), giữ chỗ hạn mức dung lượng
//!   của khách theo cỡ khai, ghi lượt, trả link. Link ghi vào khoá TẠM `files/<id tạm>` (một UUID riêng), không
//!   vào chỗ cuối `files/<id>`: link ký sẵn không thu hồi được, còn dùng được tới hạn kể cả sau khi xác nhận, nên nó
//!   không được trỏ vào nội dung đã xác nhận (nơi lưu không kiểm hash sẽ nhận PUT lại nội dung khác, cỡ khác).
//!   Khoá tạm không có dòng `files_file` nào trỏ tới: job dọn mồ côi (24 giờ, dài hơn hạn link) tự xoá nó.
//! - Xác nhận: chép khoá tạm sang chỗ cuối (ngoài transaction), vừa chép vừa đo cỡ và băm — cỡ và SHA-256 phải
//!   đúng như khai, không thì xoá khoá tạm và báo `files.upload_mismatch` (lượt vẫn còn: PUT lại rồi xác nhận lại
//!   được trước hạn); đạt thì một transaction khoá dòng lượt, tạo bản ghi `files_file` cùng ID + event
//!   `files.file_uploaded`, đánh dấu lượt xong, rồi xoá khoá tạm. Gọi lại sau khi xong trả cùng bản ghi.
//! - Loại nội dung: như tải qua máy chủ, `files` lưu loại đã khai (S3 nhận đúng loại đó vì đã ký) và
//!   trả file với `nosniff` + CSP `sandbox`; nhận loại thật bằng magic bytes là việc của `media`.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{PresignedUpload, Storage as _, UploadConstraints};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_kernel::unstable::upload::{
    DirectUpload, NewDirectUpload, UploadStatus, inspect, parse_sha256,
};
use uuid::Uuid;

use crate::config::normalize_type;
use crate::entity::FileRow;
use crate::events;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::{
    FileRecord, FileService, STORAGE_LIMIT, check_name, details, file_not_found, now,
    storage_reference,
};

/// Job dọn lượt tải lên không được xác nhận (mỗi giờ, trên mọi database).
pub(crate) const PURGE_UPLOADS: &str = "files.purge_expired_uploads";
/// Lượt quá hạn chừng này mới bị dọn: client có thể vừa PUT xong lúc hết hạn.
const PURGE_AFTER: Duration = Duration::from_hours(1);
/// Dòng của lượt đã xác nhận được giữ chừng này (xác nhận gọi lại trả cùng bản ghi).
const KEEP_COMPLETED: Duration = Duration::from_hours(24 * 7);
/// Số lượt dọn mỗi lần chạy.
const PURGE_BATCH: u64 = 200;

/// Lượt tải lên xin cấp.
#[derive(Debug, Clone)]
pub(crate) struct StartUpload {
    pub name: String,
    pub content_type: String,
    pub size: u64,
    pub sha256: String,
}

/// Lượt đã ghi và link để PUT.
#[derive(Debug, Clone)]
pub(crate) struct Started {
    pub upload: DirectUpload,
    pub link: PresignedUpload,
}

/// Kết quả xác nhận: bản ghi vừa tạo, hay bản ghi của lần xác nhận trước.
#[derive(Debug, Clone)]
pub(crate) enum Completed {
    Created(FileRecord),
    Existing(FileRecord),
}

impl FileService {
    /// Bắt đầu một lượt tải thẳng. Cần `files.upload`.
    pub(crate) async fn start_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StartUpload,
    ) -> Result<Started, Error> {
        principal.require(&FILES_UPLOAD)?;
        let mut problems: Vec<FieldError> = Vec::new();
        let name = check_name(&input.name)
            .map_err(|error| problems.extend(error.fields().iter().cloned()))
            .ok();
        let content_type = match normalize_type(&input.content_type) {
            None => {
                problems.push(FieldError::new(
                    "content_type",
                    "invalid",
                    "must be a media type like `application/pdf`",
                ));
                None
            }
            Some(kind) if !self.limits().allows(&kind) => {
                let allowed = self.limits().allowed_types.clone().unwrap_or_default().join(", ");
                problems.push(
                    FieldError::new(
                        "content_type",
                        "not_allowed",
                        "files of this type cannot be uploaded here; allowed types: {allowed}",
                    )
                    .with_param("allowed", allowed),
                );
                None
            }
            Some(kind) => Some(kind),
        };
        let max = self.direct.max_bytes;
        if input.size == 0 || input.size > max {
            problems.push(
                FieldError::new("size", "out_of_range", "must be 1 to {max} bytes")
                    .with_param("max", max),
            );
        }
        let digest = parse_sha256(&input.sha256);
        if digest.is_none() {
            problems.push(FieldError::new(
                "sha256",
                "invalid",
                "must be the SHA-256 of the content, as 64 hex digits",
            ));
        }
        let (Some(name), Some(content_type), Some(digest), true) =
            (name, content_type, digest, problems.is_empty())
        else {
            return Err(Error::validation(problems));
        };

        let id = Uuid::now_v7();
        // Khoá tạm (xem đầu file): ID riêng, không phải ID của file.
        let key = crate::entity::storage_key(Uuid::now_v7());
        let constraints = UploadConstraints::new(input.size, content_type.clone(), digest);
        let store = self.store(tenant);
        let link = store
            .presign_upload(&key, &constraints, self.direct.ttl)
            .await?
            .ok_or_else(direct_upload_unavailable)?;

        // Hạn mức dung lượng (bước 35): giữ chỗ theo cỡ khai ngay khi cấp link, xác nhận khi xong,
        // trả lại khi lượt bị dọn.
        let reference = storage_reference(id);
        let amount = i64::try_from(input.size).map_err(Error::internal)?;
        self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await?;
        let new = NewDirectUpload::new(
            id,
            principal.user_id(),
            key,
            input.size,
            autoxide_kernel::unstable::upload::hex(&digest),
            link.expires_at,
        )
        .name(name)
        .content_type(content_type);
        let inserted = async {
            let transaction = tenant.db().begin_write().await?;
            let upload = self.uploads.insert(&transaction, tenant, new).await?;
            transaction.commit().await?;
            Ok::<_, Error>(upload)
        };
        let upload = match inserted.await {
            Ok(upload) => upload,
            Err(error) => {
                self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await?;
                return Err(error);
            }
        };
        tracing::info!(upload_id = %id, size = input.size, "direct upload started");
        metrics::counter!("files_direct_uploads_started_total").increment(1);
        Ok(Started { upload, link })
    }

    /// Xác nhận lượt `id`: kiểm object rồi tạo bản ghi. Cần `files.upload` (lượt của mình) hay `files.manage` (lượt của
    /// mọi người), như route và tool khai.
    pub(crate) async fn complete_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Completed, Error> {
        principal.require_any(&[&FILES_UPLOAD, &FILES_MANAGE])?;
        // `read_latest()`: lượt vừa ghi chưa tới read replica vẫn thấy, không mở transaction ghi.
        let found = self.uploads.find(&tenant.db().read_latest(), tenant, id).await?;
        let upload = found
            .filter(|upload| upload.owner_id == principal.user_id() || principal.has(&FILES_MANAGE))
            .ok_or_else(|| upload_not_found(id))?;
        if upload.status == UploadStatus::Completed {
            return self.existing(tenant, principal, id).await.map(Completed::Existing);
        }
        if Timestamp::now() > upload.expires_at {
            return Err(upload_expired(id));
        }
        let store = self.store(tenant);
        let final_key = crate::entity::storage_key(id);
        // Lượt bắt đầu trước khi có khoá tạm ghi thẳng vào chỗ cuối: chỉ đọc lại để kiểm, không chép, không xoá.
        let staged = upload.storage_key != final_key;
        // Bản chép RIÊNG của lần xác nhận này (khoá không ai khác biết): chép khoá tạm sang đây, vừa chép vừa băm. Chỉ khi
        // đã khớp mới chép tiếp sang chỗ cuối — chỗ cuối chỉ bao giờ nhận nội dung đã kiểm, kể cả khi hai lệnh xác nhận
        // chồng nhau và khoá tạm bị đổi giữa chừng (nội dung đã kiểm của hai lệnh là một: cùng SHA-256 đã khai).
        let attempt = crate::entity::storage_key(Uuid::now_v7());
        let checked = if staged {
            copy_checked(&store, &upload.storage_key, &attempt, upload.size).await
        } else {
            inspect(&store, &upload.storage_key, 0)
                .await
                .map(|found| found.map(|found| (found.size, found.sha256)))
        };
        let (size, sha256) = match checked {
            Ok(Some(checked)) => checked,
            // Không còn khoá tạm hay chép hỏng: một lệnh xác nhận đồng thời có thể vừa xong (nó xoá khoá tạm).
            outcome => {
                forget(&store, &attempt).await;
                let now = self.uploads.find(&tenant.db().read_latest(), tenant, id).await?;
                if now.is_some_and(|upload| upload.status == UploadStatus::Completed) {
                    return self.existing(tenant, principal, id).await.map(Completed::Existing);
                }
                outcome?.ok_or_else(|| upload_incomplete(id))?
            }
        };
        let mut wrong = Vec::new();
        if size > upload.size {
            wrong.push(format!("size is more than {} bytes", upload.size));
        } else if size < upload.size {
            wrong.push(format!("size is {size} bytes, not {}", upload.size));
        } else if sha256 != upload.sha256 {
            wrong.push(format!("SHA-256 is {sha256}, not {}", upload.sha256));
        }
        if !wrong.is_empty() {
            // Không giữ nội dung sai: client PUT lại đúng file rồi xác nhận lại (trước hạn).
            forget(&store, &attempt).await;
            store.delete(&upload.storage_key).await?;
            tracing::info!(upload_id = %id, "direct upload did not match; content removed");
            return Err(upload_mismatch(&wrong.join("; ")));
        }
        if staged {
            // Bản chép riêng không ai ghi được nữa: chép sang chỗ cuối, đo lại cỡ cho chắc.
            let moved = copy_checked(&store, &attempt, &final_key, upload.size).await;
            forget(&store, &attempt).await;
            match moved? {
                Some((moved, _)) if moved == upload.size => {}
                _ => return Err(Error::internal("the checked upload copy changed while moving")),
            }
        }
        match self.save_upload(tenant, principal, &upload).await? {
            Some(file) => {
                if staged {
                    forget(&store, &upload.storage_key).await;
                }
                let reference = storage_reference(id);
                self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await?;
                tracing::info!(file_id = %id, size = file.size, "direct upload completed");
                metrics::counter!("files_uploaded_total").increment(1);
                Ok(Completed::Created(file))
            }
            // Một lệnh xác nhận khác vừa xong trước.
            None => self.existing(tenant, principal, id).await.map(Completed::Existing),
        }
    }

    /// Tạo bản ghi của lượt `upload` và đánh dấu lượt xong, trong một transaction. `None`: lượt đã
    /// được xác nhận bởi lệnh khác.
    async fn save_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        upload: &DirectUpload,
    ) -> Result<Option<FileRecord>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = self.uploads.lock(&transaction, tenant, upload.id).await?;
        if !locked.is_some_and(|locked| locked.status == UploadStatus::Pending) {
            transaction.rollback().await?;
            return Ok(None);
        }
        let file = FileRow {
            id: upload.id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: upload.owner_id,
            name: upload.name.clone(),
            content_type: upload.content_type.clone(),
            size: i64::try_from(upload.size).map_err(Error::internal)?,
            sha256: upload.sha256.clone(),
            created_at: now(),
        };
        transaction.insert(file.clone()).exec().await?;
        self.uploads.complete(&transaction, tenant, upload.id).await?;
        let event = events::FileUploaded(Change::created(details(&file)));
        let actor = Actor::from(principal);
        let subject = events::file_subject(upload.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(Some(file))
    }

    /// Bản ghi đã tạo bởi lần xác nhận trước (file có thể đã bị xoá từ đó → 404 của file).
    async fn existing(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        // `read_latest()`: bản ghi vừa tạo bởi lệnh xác nhận khác vẫn thấy, không chiếm khoá ghi.
        let file =
            tenant.db().read_latest().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        let file = file.ok_or_else(|| file_not_found(id))?;
        self.get(tenant, principal, file.id).await
    }

    /// Dọn lượt quá hạn mà không được xác nhận trên database của `sweep` (mọi khách): xoá object, dòng, trả
    /// hạn mức; xoá dòng của lượt đã xác nhận cũ. Chạy lại được. Trả số lượt bỏ dở đã dọn.
    pub(crate) async fn purge_uploads(
        &self,
        databases: &DatabaseRegistry,
        sweep: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let mut removed = 0;
        let expired =
            self.uploads.expired(&sweep.read_latest(), now - PURGE_AFTER, PURGE_BATCH).await?;
        for upload in expired {
            let Ok(tenant) = databases.tenant(upload.tenant_id).await else {
                // Khách không còn trong sổ: để nguyên, không đoán.
                continue;
            };
            self.store(&tenant).delete(&upload.storage_key).await?;
            let transaction = tenant.db().begin_write().await?;
            self.uploads.delete(&transaction, upload.tenant_id, upload.id).await?;
            transaction.commit().await?;
            let reference = storage_reference(upload.id);
            self.entitlements.release(upload.tenant_id, &STORAGE_LIMIT, &reference).await?;
            removed += 1;
        }
        let transaction = sweep.begin_write().await?;
        self.uploads.forget_completed(&transaction, now - KEEP_COMPLETED).await?;
        transaction.commit().await?;
        if removed > 0 {
            tracing::info!(uploads = removed, "abandoned direct uploads removed");
        }
        Ok(removed)
    }
}

pub(crate) struct PurgeUploads {
    pub service: Arc<FileService>,
    pub databases: DatabaseRegistry,
}

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeUploads {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.service
            .purge_uploads(
                &self.databases,
                job.all_tenants("abandoned direct uploads of every tenant"),
                Timestamp::now(),
            )
            .await
            .map(|_| ())
    }
}

fn direct_upload_unavailable() -> Error {
    Error::conflict(
        "files.direct_upload_unavailable",
        "Files are not stored where they can be uploaded straight to. Upload through \
         `POST /api/v1/files` instead.",
    )
}

pub(crate) fn upload_not_found(id: Uuid) -> Error {
    Error::not_found("files.upload_not_found", "There is no upload `{id}` of yours.")
        .with_param("id", id)
}

fn upload_expired(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_expired",
        "Upload `{id}` has expired. Start a new one with `POST /api/v1/files/uploads`.",
    )
    .with_param("id", id)
}

fn upload_incomplete(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_incomplete",
        "The file of upload `{id}` is not in storage yet. Send it to the upload link, then call \
         this again.",
    )
    .with_param("id", id)
}

fn upload_mismatch(detail: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "files.upload_mismatch",
        "The uploaded file does not match what was declared: {detail}. It was removed; send the \
         right file to the same link and complete again.",
    )
    .with_param("detail", detail)
}

#[cfg(test)]
mod tests;

/// Chép object `from` sang `to` trên `store`, vừa chép vừa đo cỡ và băm SHA-256 (một lượt đọc). Dừng chép khi
/// vượt `limit` byte (nơi lưu không kiểm cỡ không giữ được ta chép mãi): cỡ trả về khi đó là `limit + 1`. `None`:
/// chưa có object `from`.
async fn copy_checked(
    store: &dyn autoxide_kernel::unstable::storage::Storage,
    from: &str,
    to: &str,
    limit: u64,
) -> Result<Option<(u64, String)>, Error> {
    use futures_util::StreamExt as _;
    use sha2::{Digest as _, Sha256};
    let Some(file) = store.get(from).await? else { return Ok(None) };
    // `Arc<Mutex<…>>`: closure của stream bị `put` giữ (và có thể chạy ở thread khác), còn ta đọc kết quả sau khi
    // `put` xong — hai chủ cùng một trạng thái nên phải chia sẻ có khoá, không mượn được như biến thường.
    let state = Arc::new(std::sync::Mutex::new((Sha256::new(), 0u64)));
    let counted = state.clone();
    let tee = file.content.map(move |chunk| {
        let chunk = chunk?;
        let mut guard = counted.lock().map_err(|_| Error::internal("upload hash lock poisoned"))?;
        guard.1 += chunk.len() as u64;
        if guard.1 > limit {
            guard.1 = limit + 1;
            return Err(Error::internal("direct upload is larger than declared"));
        }
        guard.0.update(&chunk);
        Ok(chunk)
    });
    let written = store.put(to, Box::pin(tee)).await;
    let (hasher, size) = {
        let mut guard = state.lock().map_err(|_| Error::internal("upload hash lock poisoned"))?;
        std::mem::replace(&mut *guard, (Sha256::new(), 0))
    };
    match written {
        Ok(_) => Ok(Some((size, autoxide_kernel::unstable::upload::hex(&hasher.finalize())))),
        // Vượt cỡ khai: dừng giữa chừng là chủ ý — báo như nội dung sai cỡ.
        Err(_) if size > limit => Ok(Some((size, String::new()))),
        Err(error) => Err(error),
    }
}

/// Xoá object tạm `key`, lỗi chỉ ghi log: nó không có dòng nào trỏ tới nên job dọn mồ côi xoá sau.
async fn forget(store: &dyn autoxide_kernel::unstable::storage::Storage, key: &str) {
    if let Err(error) = store.delete(key).await {
        tracing::warn!(key, error = %error, "cannot remove a temporary upload object");
    }
}
