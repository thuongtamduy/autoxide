//! Kích thước của ảnh lưu từ trước khi máy chủ đọc nó lúc lưu: job dọn mỗi giờ (`uploads/cleanup.rs`) đọc dần, mỗi lượt một số
//! ảnh, nên nâng cấp không phải chờ. File chưa xét tìm bằng chỉ mục riêng (`files_file_unmeasured_idx`), xét xong thì ra khỏi
//! chỉ mục đó: hết file cũ thì mỗi lượt chỉ còn một câu đọc rỗng.

use std::collections::HashMap;

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::Storage as _;
use uuid::Uuid;

use super::{is_image, record};
use crate::entity::FileRow;
use crate::service::FileService;
use crate::uploads::cleanup::{Swept, open_to_sweep};

/// Số dòng đọc mỗi lô.
const BATCH: u64 = 200;
/// Số ảnh đọc nội dung mỗi lượt; còn lại để lượt sau.
const IMAGES_MAX: u64 = 2_000;
/// Số lỗi khiến lượt dừng: nơi lưu đang hỏng, thử tiếp chỉ thêm lỗi.
const FAILURES_MAX: u64 = 20;

/// Việc của một khách trong lô.
#[derive(Default)]
struct Due {
    /// Không có gì để đọc: không phải ảnh, hay đã biết kích thước.
    known: Vec<Uuid>,
    images: Vec<Uuid>,
}

impl FileService {
    /// Xét các file chưa được đo trên database của `sweep` (mọi khách), theo ID, tới hết hay tới trần của một lượt.
    pub(crate) async fn sweep_unmeasured(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
    ) -> Result<Swept, Error> {
        let read = sweep.read_latest();
        let (mut swept, mut after, mut images) = (Swept::default(), None::<Uuid>, 0);
        loop {
            let mut page =
                read.find::<FileRow>().with_deleted().filter(FileRow::MEASURED.is_null());
            if let Some(after) = after {
                page = page.filter(FileRow::ID.gt(after));
            }
            // tenant-scope: job dọn tìm file chưa đo của mọi khách trên database này.
            let rows: Vec<(TenantKey, Uuid, String, Option<i64>)> = page
                .order_asc(FileRow::ID)
                .select((FileRow::TENANT_ID, FileRow::ID, FileRow::CONTENT_TYPE, FileRow::WIDTH))
                .limit(BATCH)
                .all()
                .await?;
            let full = rows.len() as u64 == BATCH;
            after = rows.last().map(|(_, id, ..)| *id);
            let mut due: HashMap<TenantId, Due> = HashMap::new();
            for (tenant, id, content_type, width) in rows {
                let due = due.entry(TenantId::from_uuid(tenant.as_uuid())).or_default();
                let look = is_image(&content_type) && width.is_none();
                if look { &mut due.images } else { &mut due.known }.push(id);
            }
            for (tenant, due) in due {
                images += due.images.len() as u64;
                if let Err(error) = self.measure_due(tenants, tenant, due, &mut swept).await {
                    swept.failed += 1;
                    tracing::warn!(tenant_id = %tenant, error = %error, "cannot read the image sizes of a tenant");
                }
            }
            if !full || images >= IMAGES_MAX || swept.failed >= FAILURES_MAX {
                return Ok(swept);
            }
        }
    }

    async fn measure_due(
        &self,
        tenants: &TenantDirectory,
        tenant: TenantId,
        due: Due,
        swept: &mut Swept,
    ) -> Result<(), Error> {
        let Some(tenant) = open_to_sweep(tenants, tenant).await? else { return Ok(()) };
        if !due.known.is_empty() {
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<FileRow>()
                .with_deleted()
                .set(FileRow::MEASURED, Some(true))
                .filter(FileRow::ID.is_in(due.known))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        for id in due.images {
            if swept.failed >= FAILURES_MAX {
                break;
            }
            if let Err(error) = swept.count(self.measure_old(&tenant, id).await) {
                tracing::warn!(file_id = %id, error = %error, "cannot read the size of an image");
            }
        }
        Ok(())
    }

    /// Đọc và ghi kích thước của file `id` đã lưu. `false`: file vừa mất, hay lượt khác vừa đo.
    async fn measure_old(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await?;
        let Some(mut file) = found.filter(|file| file.measured.is_none()) else {
            return Ok(false);
        };
        let size = match self.measured(tenant, &file).await {
            Ok(size) => size,
            // Nội dung không còn ở nơi lưu: đọc lại mỗi giờ cũng không có gì.
            Err(error) => match self.store(tenant).head(&file.storage_key()).await {
                Ok(None) => None,
                _ => return Err(error),
            },
        };
        record(&mut file, size);
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::MEASURED, file.measured)
            .set(FileRow::WIDTH, file.width)
            .set(FileRow::HEIGHT, file.height);
        // Câu trả lời về file vừa đổi: `ETag` cũ không còn đúng.
        if size.is_some() {
            update = update.set(FileRow::UPDATED_AT, Timestamp::now());
        }
        let changed =
            update.filter(FileRow::ID.eq(id)).filter(FileRow::MEASURED.is_null()).exec().await?;
        transaction.commit().await?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
