//! Ảnh thu nhỏ: sau khi một file ảnh (JPEG, PNG, WebP, GIF tĩnh) tải xuống được — không quét thì ngay khi tạo, có quét
//! thì khi quét sạch — job [`MAKE_VARIANTS`] (đẩy trong CÙNG transaction đổi trạng thái đó) dựng ảnh các cỡ
//! `AUTOXIDE_FILES_THUMBNAIL_SIZES` (cạnh dài, giữ tỉ lệ, không phóng to; JPEG, hay WebP khi ảnh trong suốt) và lưu
//! cạnh file gốc trong cùng nơi lưu (`files-variants/<file>/<cỡ>`), thông tin ở bảng `files_variants`.
//!
//! - Ảnh không tin cậy: giới hạn pixel / bộ nhớ trước khi giải mã (`render.rs`), giải mã ngoài luồng async
//!   (`spawn_blocking`) với timeout; không dựng được thì bỏ qua (ghi log), file gốc không bị ảnh hưởng, job không thử
//!   lại. Lỗi nơi lưu / database thì job thử lại.
//! - Ảnh thu nhỏ TÍNH vào hạn mức dung lượng (`files.storage_bytes`): chiếm nơi lưu thật như mọi nội dung; mỗi ảnh giữ
//!   chỗ dưới mã riêng `files.variant:<file>:<cỡ>`. Khách hết chỗ thì không có ảnh thu nhỏ (ảnh gốc vẫn dùng được).
//! - Job cũng ghi rộng / cao của ảnh gốc (`files_file.width` / `height`), kể cả khi ảnh không có ảnh thu nhỏ nào, để trả
//!   lời module (`api::Files::public_files`) mà không giải mã ảnh.
//! - Tải: `GET /api/v1/files/{id}/content?variant=<cỡ>` (cùng quyền, cùng kiểm quét với file gốc), danh sách cỡ đã có ở
//!   `GET /api/v1/files/{id}/variants`. Xoá vĩnh viễn file thì xoá cả ảnh thu nhỏ và trả hạn mức của chúng.

pub(crate) mod render;

pub(crate) mod http;

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::Storage as _;
use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::entity::{FileRow, ShareLinkRow, VariantRow};
use crate::service::{FileService, STORAGE_LIMIT};

/// Job dựng ảnh thu nhỏ của một file.
pub(crate) const MAKE_VARIANTS: &str = "files.make_variants";
/// File gốc lớn hơn chừng này byte không có ảnh thu nhỏ (nội dung được đọc hết vào bộ nhớ để giải mã).
const SOURCE_MAX_BYTES: i64 = 64 * 1024 * 1024;
/// Thời gian tối đa dựng mọi ảnh thu nhỏ của một file.
const RENDER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Loại file có ảnh thu nhỏ.
const IMAGE_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/webp", "image/gif"];

/// Nội dung job [`MAKE_VARIANTS`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MakeVariantsJob {
    pub file_id: Uuid,
}

impl Job for MakeVariantsJob {
    const KIND: &'static str = MAKE_VARIANTS;
}

/// Mã giữ chỗ hạn mức của ảnh thu nhỏ `variant` (mỗi dòng một mã: hai job chồng nhau không giữ chung một chỗ).
pub(crate) fn variant_reference(variant: &VariantRow) -> String {
    format!("files.variant:{}", variant.id)
}

/// Số lần dựng ảnh thu nhỏ chạy cùng lúc trong một tiến trình: timeout không dừng được luồng đang giải mã (nó chạy
/// tiếp tới xong), nên giới hạn số luồng để nhiều ảnh nặng cùng lúc không chiếm hết CPU / bộ nhớ.
static RENDERING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Tên gửi khi tải ảnh thu nhỏ: tên file gốc bỏ đuôi, thêm cỡ và đuôi của loại ảnh (`anh-256.jpg`).
pub(crate) fn variant_name(name: &str, variant: &VariantRow) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let extension = if variant.content_type == "image/webp" { "webp" } else { "jpg" };
    format!("{stem}-{}.{extension}", variant.size)
}

impl FileService {
    /// Đẩy job dựng ảnh thu nhỏ của `file` trong `transaction` khiến nó tải được (tạo file không quét, hay ghi kết quả
    /// quét sạch), nếu bật ảnh thu nhỏ và file là ảnh.
    pub(crate) async fn queue_variants(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: &FileRow,
    ) -> Result<(), Error> {
        if self.thumbnails.sizes.is_empty() || !IMAGE_TYPES.contains(&file.content_type.as_str()) {
            return Ok(());
        }
        let options =
            EnqueueOptions::default().unique_while_pending(format!("variants:{}", file.id));
        let job = MakeVariantsJob { file_id: file.id };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    /// Thân job [`MAKE_VARIANTS`]: dựng các cỡ còn thiếu của file `id`, ghi kích thước ảnh gốc nếu chưa biết. `Err`:
    /// thử lại sau.
    pub(crate) async fn make_variants(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let file =
            tenant.db().read_latest().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        let Some(file) = file.filter(|file| crate::scan::ensure_downloadable(file).is_ok()) else {
            return Ok(());
        };
        if !IMAGE_TYPES.contains(&file.content_type.as_str()) || file.size > SOURCE_MAX_BYTES {
            return Ok(());
        }
        let existing: Vec<(i64,)> = tenant
            .db()
            .read_latest()
            .find::<VariantRow>()
            .filter(VariantRow::FILE_ID.eq(id))
            .select((VariantRow::SIZE,))
            .all()
            .await?;
        let sizes: Vec<u32> = self
            .thumbnails
            .sizes
            .iter()
            .copied()
            .filter(|size| !existing.iter().any(|(made,)| *made == i64::from(*size)))
            .collect();
        if sizes.is_empty() && file.width.is_some() {
            return Ok(());
        }
        let store = self.store(tenant);
        let stored = store.get(&file.storage_key()).await?.ok_or_else(|| {
            Error::internal(format!("the content of file {id} is missing from storage"))
        })?;
        let chunks: Vec<bytes::Bytes> = stored.content.try_collect().await?;
        let source = chunks.concat();
        let max_pixels = self.thumbnails.max_pixels;
        let permit = RENDERING.acquire().await.map_err(Error::internal)?;
        // Giấy phép đi theo luồng giải mã: giữ tới khi luồng xong thật, kể cả khi ta đã thôi chờ vì quá hạn.
        let work = tokio::task::spawn_blocking(move || {
            let made = render::render(&source, &sizes, max_pixels);
            drop(permit);
            made
        });
        let (dimensions, made) = match tokio::time::timeout(RENDER_TIMEOUT, work).await {
            Ok(Ok(render::Rendering { dimensions, thumbnails: Ok(made) })) => (dimensions, made),
            Ok(Ok(render::Rendering { dimensions, thumbnails: Err(reason) })) => {
                tracing::info!(file_id = %id, reason, "no thumbnails for this image");
                metrics::counter!("files_thumbnails_total", "result" => "skipped").increment(1);
                (dimensions, Vec::new())
            }
            Ok(Err(panic)) => {
                // Bộ giải mã panic trên ảnh hỏng: coi như không dựng được, không thử lại.
                tracing::warn!(file_id = %id, error = %panic, "thumbnail rendering failed");
                metrics::counter!("files_thumbnails_total", "result" => "skipped").increment(1);
                return Ok(());
            }
            Err(_) => {
                tracing::warn!(file_id = %id, "thumbnail rendering took too long; skipped");
                metrics::counter!("files_thumbnails_total", "result" => "skipped").increment(1);
                return Ok(());
            }
        };
        let mut kept = Vec::new();
        for rendered in made {
            let size = i64::from(rendered.size);
            let bytes = i64::try_from(rendered.bytes.len()).map_err(Error::internal)?;
            let row = VariantRow {
                tenant_id: TenantKey::new(tenant.id()),
                id: Uuid::now_v7(),
                file_id: id,
                size,
                content_type: rendered.content_type.to_owned(),
                bytes,
                width: i64::from(rendered.width),
                height: i64::from(rendered.height),
                sha256: crate::uploads::hex(&Sha256::digest(&rendered.bytes)),
                created_at: Timestamp::now(),
            };
            // Hạn mức: giữ chỗ từng ảnh; hết chỗ thì bỏ các ảnh còn lại.
            let reference = variant_reference(&row);
            if let Err(error) =
                self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, bytes, &reference).await
            {
                if error.code() == "limit_exceeded" {
                    tracing::info!(file_id = %id, size, "no storage quota left for a thumbnail");
                    break;
                }
                self.drop_made(tenant, &kept).await;
                return Err(error);
            }
            let content = futures_util::stream::iter([Ok(bytes::Bytes::from(rendered.bytes))]);
            if let Err(error) = store.put(&row.storage_key(), Box::pin(content)).await {
                self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await.ok();
                self.drop_made(tenant, &kept).await;
                return Err(error);
            }
            kept.push(row);
        }
        let dimensions = dimensions.filter(|_| file.width.is_none());
        if kept.is_empty() && dimensions.is_none() {
            return Ok(());
        }
        let skipped = match self.save_variants(tenant, id, dimensions, &kept).await {
            Ok(skipped) => skipped,
            Err(error) => {
                self.drop_made(tenant, &kept).await;
                return Err(error);
            }
        };
        // Cỡ một job khác vừa lưu trước: bỏ bản của ta (nội dung ở khoá riêng của dòng ta, không đụng bản kia).
        let (kept, skipped): (Vec<VariantRow>, Vec<VariantRow>) =
            kept.into_iter().partition(|row| !skipped.contains(&row.id));
        self.drop_made(tenant, &skipped).await;
        for row in &kept {
            let reference = variant_reference(row);
            if let Err(error) =
                self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await
            {
                // Chỗ giữ tự hết hạn; bộ đếm đối soát (`StorageCounter`) cộng ảnh thu nhỏ nên số dùng được sửa lại.
                tracing::warn!(file_id = %id, error = %error, "cannot confirm the storage of a thumbnail");
            }
        }
        if kept.is_empty() {
            return Ok(());
        }
        metrics::counter!("files_thumbnails_total", "result" => "made")
            .increment(kept.len() as u64);
        tracing::info!(file_id = %id, count = kept.len(), "thumbnails made");
        Ok(())
    }

    /// Lưu kích thước ảnh gốc (`dimensions`, nếu có) và dòng ảnh thu nhỏ, chỉ khi file còn dòng (khoá dòng file: lệnh
    /// xoá vĩnh viễn chạy song song hoặc chờ transaction này rồi xoá luôn ảnh thu nhỏ, hoặc đã xoá xong và ta không lưu
    /// gì). Cỡ đã có dòng (một job khác lưu trước — khoá dòng file xếp hai job nối nhau) thì không lưu: trả ID các dòng
    /// bị bỏ.
    async fn save_variants(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        dimensions: Option<(u32, u32)>,
        rows: &[VariantRow],
    ) -> Result<Vec<Uuid>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let file = transaction
            .find::<FileRow>()
            .with_deleted()
            .for_update()
            .filter(FileRow::ID.eq(id))
            .one()
            .await?;
        if file.is_none() {
            transaction.rollback().await?;
            return Err(crate::service::file_not_found(id));
        }
        if let Some((width, height)) = dimensions {
            // Cả file vừa vào thùng rác: khôi phục thì vẫn có kích thước. Không đổi `updated_at` (`FileRow::width`).
            transaction
                .update::<FileRow>()
                .with_deleted()
                .set(FileRow::WIDTH, Some(i64::from(width)))
                .set(FileRow::HEIGHT, Some(i64::from(height)))
                .filter(FileRow::ID.eq(id))
                .exec()
                .await?;
        }
        let existing: Vec<(i64,)> = transaction
            .find::<VariantRow>()
            .filter(VariantRow::FILE_ID.eq(id))
            .select((VariantRow::SIZE,))
            .all()
            .await?;
        let mut skipped = Vec::new();
        for row in rows {
            if existing.iter().any(|(size,)| *size == row.size) {
                skipped.push(row.id);
                continue;
            }
            transaction.insert(row.clone()).exec().await?;
        }
        transaction.commit().await?;
        Ok(skipped)
    }

    /// Bỏ các ảnh vừa dựng mà không lưu được dòng: nội dung và chỗ giữ hạn mức.
    async fn drop_made(&self, tenant: &TenantContext, rows: &[VariantRow]) {
        self.forget_variants(tenant, rows).await;
    }

    /// Xoá nội dung và trả hạn mức của `rows` (dòng đã xoá hay chưa từng lưu). Lỗi chỉ ghi log: nội dung sót lại là mồ
    /// côi, job dọn mồ côi xoá sau.
    pub(crate) async fn forget_variants(&self, tenant: &TenantContext, rows: &[VariantRow]) {
        let store = self.store(tenant);
        for row in rows {
            let reference = variant_reference(row);
            if let Err(error) =
                self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
            {
                tracing::warn!(file_id = %row.file_id, error = %error, "cannot release a thumbnail's quota");
            }
            if let Err(error) = store.delete(&row.storage_key()).await {
                tracing::warn!(file_id = %row.file_id, error = %error, "thumbnail deleted but its content remains");
            }
        }
    }

    /// Một trang ảnh thu nhỏ của file `id` theo cỡ (nhỏ trước, mặc định). Ai xem được file thì xem được.
    pub(crate) async fn list_variants(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<VariantRow>, Error> {
        self.get(tenant, principal, id).await?;
        tenant
            .db()
            .read()
            .find::<VariantRow>()
            .filter(VariantRow::FILE_ID.eq(id))
            .page_by(VariantRow::SIZE, |row| row.size, VariantRow::ID, page)
            .await
    }
}

/// Xoá trong `transaction` mọi thứ đi theo các file `ids` sắp bị xoá hẳn: link chia sẻ và dòng ảnh thu nhỏ. Trả dòng ảnh
/// thu nhỏ đã xoá, để sau khi commit xoá nội dung và trả hạn mức ([`FileService::forget_variants`]).
pub(crate) async fn drop_dependents(
    transaction: &TenantTx,
    ids: &[Uuid],
) -> Result<Vec<VariantRow>, Error> {
    let variants = transaction
        .find::<VariantRow>()
        .filter(VariantRow::FILE_ID.is_in(ids.iter().copied()))
        .all()
        .await?;
    transaction
        .delete::<VariantRow>()
        .filter(VariantRow::FILE_ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    transaction
        .delete::<ShareLinkRow>()
        .filter(ShareLinkRow::FILE_ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    Ok(variants)
}

/// Chạy job [`MAKE_VARIANTS`].
pub(crate) struct MakeVariants {
    pub service: Arc<FileService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for MakeVariants {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: MakeVariantsJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("a thumbnail job without tenant"))?;
        self.service.make_variants(tenant, payload.file_id).await
    }
}

#[cfg(test)]
mod tests;
