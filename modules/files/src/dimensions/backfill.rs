//! Kích thước của ảnh lưu từ trước khi máy chủ đọc nó lúc lưu: job dọn mỗi giờ (`uploads/cleanup.rs`) đọc dần, mỗi lượt một số
//! ảnh, nên nâng cấp không phải chờ. File chưa xét tìm bằng chỉ mục riêng (`files_file_unmeasured_idx`), xét xong thì ra khỏi
//! chỉ mục đó: hết file cũ thì mỗi lượt chỉ còn một câu đọc rỗng.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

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

/// Trần của một lượt; còn lại để lượt sau.
#[derive(Clone, Copy)]
struct Limits {
    /// Số dòng đọc mỗi lô.
    batch: u64,
    /// Số ảnh đọc nội dung.
    images: u64,
    /// Số ảnh hỏng LIỀN NHAU: nơi lưu đang không trả lời, thử tiếp chỉ thêm lỗi. Ảnh hỏng rải rác thì không dừng: chúng đứng đầu hàng
    /// ở mọi lượt, dừng vì chúng là ảnh phía sau không bao giờ tới lượt.
    failures: u64,
    /// Ngắn hơn hạn chạy của job (chưa tới 5 phút, chung với các phần dọn khác), để lượt nào cũng kết thúc êm.
    time: Duration,
}

const LIMITS: Limits =
    Limits { batch: 200, images: 2_000, failures: 20, time: Duration::from_secs(120) };

/// Việc của một khách trong lô.
#[derive(Default)]
struct Due {
    /// Không phải ảnh.
    others: Vec<Uuid>,
    /// Đã biết kích thước.
    known: Vec<Uuid>,
    images: Vec<Uuid>,
}

/// Một lượt đang chạy.
struct Run {
    limits: Limits,
    started: Instant,
    swept: Swept,
    images: u64,
    failures: u64,
    /// Khách không mở hay không ghi được ở lượt này: bỏ qua, mỗi khách tính một lỗi và không ăn vào trần của khách khác.
    closed: HashSet<TenantId>,
}

impl Run {
    fn over(&self) -> bool {
        self.images >= self.limits.images
            || self.failures >= self.limits.failures
            || self.started.elapsed() >= self.limits.time
    }
}

impl FileService {
    /// Xét các file chưa được đo trên database của `sweep` (mọi khách), theo ID, tới hết hay tới trần của một lượt.
    pub(crate) async fn sweep_unmeasured(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
    ) -> Result<Swept, Error> {
        self.sweep_unmeasured_within(tenants, sweep, LIMITS).await
    }

    async fn sweep_unmeasured_within(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        limits: Limits,
    ) -> Result<Swept, Error> {
        let read = sweep.read_latest();
        let mut run = Run {
            limits,
            started: Instant::now(),
            swept: Swept::default(),
            images: 0,
            failures: 0,
            closed: HashSet::new(),
        };
        let mut after = None::<Uuid>;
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
                .limit(limits.batch)
                .all()
                .await?;
            let full = rows.len() as u64 == limits.batch;
            after = rows.last().map(|(_, id, ..)| *id);
            let mut due: HashMap<TenantId, Due> = HashMap::new();
            for (tenant, id, content_type, width) in rows {
                let tenant = TenantId::from_uuid(tenant.as_uuid());
                if run.closed.contains(&tenant) {
                    continue;
                }
                let due = due.entry(tenant).or_default();
                match (width, is_image(&content_type)) {
                    (Some(_), _) => &mut due.known,
                    (None, true) => &mut due.images,
                    (None, false) => &mut due.others,
                }
                .push(id);
            }
            for (tenant, due) in due {
                if let Err(error) = self.measure_due(tenants, tenant, due, &mut run).await {
                    run.swept.failed += 1;
                    run.closed.insert(tenant);
                    tracing::warn!(tenant_id = %tenant, error = %error, "cannot read the image sizes of a tenant");
                }
            }
            if !full || run.over() {
                return Ok(run.swept);
            }
        }
    }

    async fn measure_due(
        &self,
        tenants: &TenantDirectory,
        id: TenantId,
        due: Due,
        run: &mut Run,
    ) -> Result<(), Error> {
        let Some(tenant) = open_to_sweep(tenants, id).await? else {
            run.closed.insert(id);
            return Ok(());
        };
        if !due.others.is_empty() || !due.known.is_empty() {
            let transaction = tenant.db().begin_write().await?;
            let looked = || {
                let update = transaction.update::<FileRow>().with_deleted();
                update.set(FileRow::MEASURED, Some(true))
            };
            if !due.others.is_empty() {
                looked().filter(FileRow::ID.is_in(due.others)).exec().await?;
            }
            if !due.known.is_empty() {
                // Bản trước biết kích thước mà không trả ra: câu trả lời về file cũng vừa đổi, như ảnh đọc ở dưới.
                let update = looked().set(FileRow::UPDATED_AT, Timestamp::now());
                update.filter(FileRow::ID.is_in(due.known)).exec().await?;
            }
            transaction.commit().await?;
        }
        for id in due.images {
            if run.over() {
                break;
            }
            run.images += 1;
            match run.swept.count(self.measure_old(&tenant, id).await) {
                Ok(()) => run.failures = 0,
                Err(error) => {
                    run.failures += 1;
                    tracing::warn!(file_id = %id, error = %error, "cannot read the size of an image");
                }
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
            // Nội dung không còn, hay chỉ còn một phần, ở nơi lưu: đọc lại mỗi giờ cũng không có gì.
            Err(error) => {
                let stored = self.store(tenant).head(&file.storage_key()).await?;
                if stored.is_some_and(|stored| i64::try_from(stored.size) == Ok(file.size)) {
                    return Err(error);
                }
                None
            }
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
