//! Kết thúc và dọn lượt tải lên (xem đầu `uploads.rs`): huỷ / dọn / hỏng đều xoá (hay đóng) dòng trong một
//! transaction và đẩy job [`REMOVE_CONTENT`] xoá nội dung tạm theo lô và huỷ multipart upload trên S3 (chạy lại được
//! tới khi xong); job [`SWEEP`] mỗi giờ dọn lượt quá hạn và file chờ quét quá lâu; tài khoản bị xoá thì lượt của người
//! đó bị xoá cùng nội dung.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
use autoxide_kernel::unstable::tenancy::ensure_serving;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::complete::FAILED_CODE;
use super::upload_closed;
use crate::entity::{
    PartRow, UPLOAD_COMPLETED, UPLOAD_COMPLETING, UPLOAD_FAILED, UPLOAD_PENDING, UploadRow,
    parts_prefix,
};
use crate::service::{FileService, STORAGE_LIMIT, storage_reference};

/// Job dọn mỗi giờ, trên mọi database (bảng nằm ở database của từng khách): lượt bỏ dở, lượt kẹt, file chờ quét quá
/// lâu.
pub(crate) const SWEEP: &str = "files.sweep_uploads";
/// Job xoá nội dung tạm của một lượt đã kết thúc.
pub(crate) const REMOVE_CONTENT: &str = "files.remove_upload_content";
/// Dòng của lượt đã kết thúc (xong, hỏng) được giữ chừng này (hoàn tất gọi lại trả cùng file, xem lỗi).
// Một nguồn với hạn lưu khai cho danh mục lưu trữ (`retention.rs`). `as` u32 → i64 không mất giá trị; `i64::from` chưa
// dùng được trong `const`.
const KEEP_ENDED: Duration =
    Duration::from_hours(24 * crate::retention::ENDED_UPLOAD_KEEP_DAYS as i64);
/// Số dòng đọc mỗi lượt khi dọn; job đi tiếp tới hết.
const SWEEP_BATCH: u64 = 100;
/// Số lượt xoá mỗi transaction khi xoá tài khoản.
const ERASE_BATCH: usize = 200;
/// Số khoá liệt kê mỗi lượt khi xoá nội dung tạm.
const REMOVE_BATCH: usize = 500;

/// Nội dung job [`REMOVE_CONTENT`]: lượt, và multipart upload của nó trên nơi lưu (nếu có) để huỷ.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RemoveContentJob {
    pub upload_id: Uuid,
    #[serde(default)]
    pub storage_key: Option<String>,
    #[serde(default)]
    pub multipart_id: Option<String>,
}

impl Job for RemoveContentJob {
    const KIND: &'static str = REMOVE_CONTENT;
}

impl FileService {
    /// Huỷ lượt `id`: xoá dòng lượt và dòng phần, trả chỗ giữ; nội dung tạm do job xoá. Lượt đang hoàn tất hay đã xong
    /// thì không huỷ được.
    pub(crate) async fn cancel_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        self.visible_upload(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<UploadRow>().for_update().filter(UploadRow::ID.eq(id)).one().await?;
        let upload = match locked {
            Some(upload)
                if !matches!(upload.status.as_str(), UPLOAD_COMPLETED | UPLOAD_COMPLETING) =>
            {
                upload
            }
            other => {
                transaction.rollback().await?;
                return Err(other
                    .map_or_else(|| super::upload_not_found(id), |upload| upload_closed(&upload)));
            }
        };
        self.end_upload(&transaction, tenant, &upload).await?;
        transaction.commit().await?;
        if upload.status == UPLOAD_PENDING {
            self.release_hold(tenant, id).await;
        }
        tracing::info!(upload_id = %id, "upload cancelled");
        Ok(())
    }

    /// Trong `transaction` (đã khoá dòng lượt): xoá dòng phần và dòng lượt, đẩy job xoá nội dung tạm.
    async fn end_upload(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        upload: &UploadRow,
    ) -> Result<(), Error> {
        transaction.delete::<PartRow>().filter(PartRow::UPLOAD_ID.eq(upload.id)).exec().await?;
        transaction.delete::<UploadRow>().filter(UploadRow::ID.eq(upload.id)).exec().await?;
        self.remove_content_later(transaction, tenant, upload).await
    }

    /// Trong `transaction`: đẩy job xoá nội dung tạm của `upload` (một job mỗi lượt).
    pub(crate) async fn remove_content_later(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        upload: &UploadRow,
    ) -> Result<(), Error> {
        let options =
            EnqueueOptions::default().unique_while_pending(format!("content:{}", upload.id));
        let job = RemoveContentJob {
            upload_id: upload.id,
            storage_key: upload.storage_key.clone(),
            multipart_id: upload.multipart_id.clone(),
        };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    /// Trả chỗ giữ trong hạn mức của lượt `id`. Lỗi chỉ ghi log: chỗ sót được job đối soát hạn mức sửa lại (bộ đếm chỉ
    /// cộng lượt còn sống).
    pub(crate) async fn release_hold(&self, tenant: &TenantContext, id: Uuid) {
        release_hold(Some(&self.entitlements), tenant, id).await;
    }

    /// Dọn trên database của `sweep` (mọi khách), từng lô tới hết: lượt `pending` quá hạn (như huỷ), lượt `completing`
    /// quá hạn hoàn tất (thành `failed`), dòng của lượt đã kết thúc cũ, file chờ quét quá lâu (`scan.rs`), chứng cứ quá ngày
    /// giữ (`evidence.rs`), ảnh chưa đo kích thước (`dimensions/backfill.rs`). Một lượt lỗi
    /// (khách không mở được, database bận) không chặn lượt khác: đi tiếp theo con trỏ (`expires_at`, `id`), lần chạy
    /// sau thử lại. Chạy lại được. Trả số lượt bỏ dở / kẹt đã dọn.
    pub(crate) async fn sweep_uploads(
        &self,
        tenants: &TenantDirectory,
        sweep: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let started = std::time::Instant::now();
        let mut removed = 0;
        let mut failed = 0;
        let mut after: Option<(Timestamp, Uuid)> = None;
        // Handle đọc sống suốt vòng lặp: câu truy vấn mượn nó.
        let read = sweep.read_latest();
        loop {
            let mut page = read
                .find::<UploadRow>()
                .filter(
                    UploadRow::STATUS
                        .is_in([UPLOAD_PENDING.to_owned(), UPLOAD_COMPLETING.to_owned()]),
                )
                .filter(UploadRow::EXPIRES_AT.lt(now));
            if let Some((expires_at, id)) = after {
                page = page.filter(
                    Cond::any().with(UploadRow::EXPIRES_AT.gt(expires_at)).with(
                        Cond::all()
                            .with(UploadRow::EXPIRES_AT.eq(expires_at))
                            .with(UploadRow::ID.gt(id)),
                    ),
                );
            }
            // tenant-scope: job dọn quét lượt quá hạn của mọi khách trên database này.
            let expired: Vec<(TenantKey, Uuid, Timestamp, String)> = page
                .order_asc(UploadRow::EXPIRES_AT)
                .order_asc(UploadRow::ID)
                .select((
                    UploadRow::TENANT_ID,
                    UploadRow::ID,
                    UploadRow::EXPIRES_AT,
                    UploadRow::STATUS,
                ))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            let full = expired.len() as u64 == SWEEP_BATCH;
            for (tenant_id, id, expires_at, status) in expired {
                after = Some((expires_at, id));
                let tenant = TenantId::from_uuid(tenant_id.as_uuid());
                let stuck = status == UPLOAD_COMPLETING;
                match self.sweep_one(tenants, tenant, id, stuck, now).await {
                    Ok(true) => removed += 1,
                    Ok(false) => {}
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(upload_id = %id, error = %error, "cannot remove an expired upload");
                    }
                }
            }
            if !full {
                break;
            }
        }
        let ended = self.sweep_ended(tenants, &sweep, now).await?;
        let stale = self.sweep_stale_scans(tenants, &sweep, now).await?;
        let evidence = self.sweep_evidence(tenants, &sweep, now).await?;
        let unscanned = self.sweep_unscanned(tenants, &sweep, now).await?;
        let expired = self.sweep_expired(tenants, &sweep, now).await?;
        let measured = self.sweep_unmeasured(tenants, &sweep, started, now).await?;
        let parts = [&ended, &stale, &evidence, &unscanned, &expired, &measured];
        failed += parts.iter().map(|part| part.failed).sum::<u64>();
        if removed > 0 || failed > 0 || parts.iter().any(|part| part.done > 0) {
            tracing::info!(
                uploads = removed,
                failed,
                ended_uploads = ended.done,
                stale_scans = stale.done,
                evidence = evidence.done,
                scans = unscanned.done,
                expired = expired.done,
                measured_images = measured.done,
                "uploads swept"
            );
        }
        Ok(removed)
    }

    /// Xoá dòng của lượt đã kết thúc quá [`KEEP_ENDED`], mỗi khách một transaction: khách đang nâng cấp thì để lần sau ([`open_to_sweep`]), khách lỗi
    /// không chặn khách khác.
    async fn sweep_ended(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Swept, Error> {
        let old = || {
            Cond::all()
                .with(
                    UploadRow::STATUS
                        .is_in([UPLOAD_COMPLETED.to_owned(), UPLOAD_FAILED.to_owned()]),
                )
                .with(UploadRow::EXPIRES_AT.lt(now - KEEP_ENDED))
        };
        // tenant-scope: job dọn tìm khách có lượt đã kết thúc từ lâu, trên database này.
        let read = sweep.read_latest();
        let held = read.find::<UploadRow>().filter(old()).select((UploadRow::TENANT_ID,));
        let held: Vec<(TenantKey,)> = held.group_by(UploadRow::TENANT_ID).all().await?;
        let mut swept = Swept::default();
        for (tenant,) in held {
            let id = TenantId::from_uuid(tenant.as_uuid());
            let removed = async {
                let Some(tenant) = open_to_sweep(tenants, id).await? else { return Ok(false) };
                let transaction = tenant.db().begin_write().await?;
                transaction.delete::<UploadRow>().filter(old()).exec().await?;
                transaction.commit().await?;
                Ok(true)
            };
            if let Err(error) = swept.count(removed.await) {
                tracing::warn!(tenant_id = %id, error = %error, "cannot remove the ended uploads of a tenant");
            }
        }
        Ok(swept)
    }

    /// Dọn lượt `id` của khách `tenant_id` nếu nó vẫn `pending` và quá hạn; `stuck`: lượt `completing` quá hạn hoàn
    /// tất (job đã bỏ cuộc mà không kịp đánh dấu), thành `failed`.
    async fn sweep_one(
        &self,
        tenants: &TenantDirectory,
        tenant_id: TenantId,
        id: Uuid,
        stuck: bool,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let Some(tenant) = open_to_sweep(tenants, tenant_id).await? else { return Ok(false) };
        if stuck {
            return self.fail_upload(&tenant, id, FAILED_CODE).await;
        }
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<UploadRow>().for_update().filter(UploadRow::ID.eq(id)).one().await?;
        let Some(upload) =
            locked.filter(|upload| upload.status == UPLOAD_PENDING && upload.expires_at < now)
        else {
            transaction.rollback().await?;
            return Ok(false);
        };
        self.end_upload(&transaction, &tenant, &upload).await?;
        transaction.commit().await?;
        self.release_hold(&tenant, id).await;
        Ok(true)
    }
}

/// Kết quả một phần của lượt dọn: số thứ đã xử lý, số thứ lỗi (lần chạy sau thử lại).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Swept {
    pub done: u64,
    pub failed: u64,
}

impl Swept {
    /// Đếm một thứ: `true` đã xử lý, `false` không còn gì phải làm. Trả lại lỗi để nơi gọi ghi log.
    pub(crate) fn count(&mut self, outcome: Result<bool, Error>) -> Result<(), Error> {
        match outcome {
            Ok(done) => self.done += u64::from(done),
            Err(error) => {
                self.failed += 1;
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Khách `tenant` để một lượt dọn của cả máy chủ ghi vào. `None`: để lần sau, khách đang tạo dở hay database của nó đang
/// nâng cấp. Khách tạm khoá thì vẫn dọn. Lỗi: khách không còn trong sổ, hay chưa mở được
/// database của nó.
pub(crate) async fn open_to_sweep(
    tenants: &TenantDirectory,
    tenant: TenantId,
) -> Result<Option<TenantContext>, Error> {
    let tenant = tenants.open_other_tenant(tenant, &crate::SWEEP_UPLOADS_REASON).await?;
    let away = ensure_serving(&tenant).is_err_and(|error| error.kind().status() >= 500);
    Ok((!away).then_some(tenant))
}

/// Trả chỗ giữ của lượt `id` qua `entitlements` (không có: module đang tắt, job đối soát sửa sau).
async fn release_hold(entitlements: Option<&EntitlementsHandle>, tenant: &TenantContext, id: Uuid) {
    let Some(entitlements) = entitlements else { return };
    if let Err(error) =
        entitlements.release(tenant.id(), &STORAGE_LIMIT, &storage_reference(id)).await
    {
        tracing::warn!(upload_id = %id, error = %error, "cannot release the storage held by an upload");
    }
}

/// Xoá nội dung tạm của lượt `upload` ở nơi lưu `store`: huỷ multipart upload (nếu có) rồi xoá từng trang khoá dưới
/// `files-parts/<lượt>/` (cả khoá không còn dòng nào trỏ tới). Chạy lại được.
pub(super) async fn remove_content(
    store: &TenantStorage,
    upload: Uuid,
    multipart: Option<(&str, &str)>,
) -> Result<u64, Error> {
    if let Some((key, multipart_id)) = multipart {
        store.abort_multipart_upload(key, multipart_id).await?;
    }
    let prefix = parts_prefix(upload);
    let mut removed = 0;
    let mut after: Option<String> = None;
    loop {
        let page = store.list_keys(&prefix, after.as_deref(), REMOVE_BATCH).await?;
        for key in &page.keys {
            store.delete(key).await?;
            removed += 1;
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(removed),
        }
    }
}

pub(crate) struct Sweep {
    pub service: Arc<FileService>,
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.service
            .sweep_uploads(
                &self.tenants,
                job.sweep_all_tenants(&crate::SWEEP_UPLOADS_REASON)?,
                Timestamp::now(),
            )
            .await
            .map(drop)
    }
}

/// Chạy job [`REMOVE_CONTENT`].
pub(crate) struct RemoveContent {
    pub service: Arc<FileService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for RemoveContent {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RemoveContentJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("an upload job without tenant"))?;
        // Phòng hờ: lượt còn sống (không bao giờ có job cho nó) thì không đụng tới nội dung của nó.
        let live = tenant
            .db()
            .read_latest()
            .find::<UploadRow>()
            .filter(UploadRow::ID.eq(payload.upload_id))
            .filter(
                UploadRow::STATUS.is_in([UPLOAD_PENDING.to_owned(), UPLOAD_COMPLETING.to_owned()]),
            )
            .one()
            .await?;
        if live.is_some() {
            return Ok(());
        }
        let multipart = payload.storage_key.as_deref().zip(payload.multipart_id.as_deref());
        let store = self.service.store(tenant);
        let removed = remove_content(&store, payload.upload_id, multipart).await?;
        tracing::debug!(upload_id = %payload.upload_id, removed, "upload content removed");
        Ok(())
    }
}

/// Lượt tải lên của người dùng `user_id` cho bản xuất dữ liệu cá nhân (không kèm nội dung).
pub(crate) async fn export_uploads(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<serde_json::Value>, Error> {
    let uploads = tenant
        .db()
        .read()
        .find::<UploadRow>()
        .filter(UploadRow::OWNER_ID.eq(user_id))
        .order_asc(UploadRow::ID)
        .all()
        .await?;
    Ok(uploads
        .iter()
        .map(|upload| {
            serde_json::json!({
                "id": upload.id,
                "name": upload.name,
                "content_type": upload.content_type,
                "size": upload.size,
                "status": upload.status,
                "file_id": upload.file_id,
                "created_at": upload.created_at,
                "expires_at": upload.expires_at,
            })
        })
        .collect())
}

/// Tài khoản `user_id` bị xoá: xoá mọi lượt của người đó — nội dung tạm TRƯỚC (huỷ multipart upload), dòng sau, trả
/// chỗ giữ. Lỗi xoá nội dung thì trả lỗi khi dòng còn nguyên: event được thử lại. File đã tạo từ lượt do phần xoá file
/// của người dùng lo (chạy sau, nên file một lệnh hoàn tất vừa tạo cũng bị xoá).
pub(crate) async fn erase_user_uploads(
    tenant: &TenantContext,
    store: &TenantStorage,
    entitlements: Option<&EntitlementsHandle>,
    user_id: Uuid,
) -> Result<u64, Error> {
    let uploads = tenant
        .db()
        .read_latest()
        .find::<UploadRow>()
        .filter(UploadRow::OWNER_ID.eq(user_id))
        .all()
        .await?;
    for upload in &uploads {
        if upload.status != UPLOAD_COMPLETED {
            let multipart = upload.storage_key.as_deref().zip(upload.multipart_id.as_deref());
            remove_content(store, upload.id, multipart).await?;
        }
    }
    // Từng lô, mỗi lô một transaction ngắn: một người có thể có rất nhiều lượt; danh sách `IN` dài vượt giới hạn tham
    // số của một câu.
    for batch in uploads.chunks(ERASE_BATCH) {
        let ids: Vec<Uuid> = batch.iter().map(|upload| upload.id).collect();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<PartRow>()
            .filter(PartRow::UPLOAD_ID.is_in(ids.clone()))
            .exec()
            .await?;
        transaction.delete::<UploadRow>().filter(UploadRow::ID.is_in(ids)).exec().await?;
        transaction.commit().await?;
    }
    for upload in &uploads {
        if matches!(upload.status.as_str(), UPLOAD_PENDING | UPLOAD_COMPLETING) {
            release_hold(entitlements, tenant, upload.id).await;
        }
    }
    Ok(uploads.len() as u64)
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
