//! Kích thước của ảnh lưu từ trước khi máy chủ đọc nó lúc lưu: job dọn mỗi giờ (`uploads/cleanup.rs`) đọc dần, mỗi lượt một số
//! ảnh, nên nâng cấp không phải chờ. File chưa xét tìm bằng chỉ mục riêng (`files_file_unmeasured_idx`), xét xong thì ra khỏi
//! chỉ mục đó: hết file cũ thì mỗi lượt chỉ còn một câu đọc rỗng.
//!
//! Một ảnh không đọc được: lỗi của riêng nó (mất, cụt, bị khoá), hay nơi lưu đang hỏng? Hỏi nơi lưu về chính ảnh đó không phân biệt
//! được: ổ đĩa chưa gắn cũng trả lời "không có file". Nên đọc thử một ảnh đã biết là tốt ([`FileService::storage_answers`]): đọc
//! được thì ảnh kia thành "đã xét, không có kích thước" và không chặn đường ảnh sau nữa; không đọc được thì dừng lượt, không đánh
//! dấu gì.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::{Size, is_image, record};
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
    /// Số ảnh hỏng khi chưa có ảnh tốt nào để so.
    failures: u64,
    /// Cả lượt, xét giữa hai ảnh. Cộng các lần đọc của ảnh cuối vẫn ngắn hơn hạn chạy của job (chưa tới 5 phút, chung với các
    /// phần dọn khác), để lượt nào cũng kết thúc êm.
    time: Duration,
    /// Một lần đọc: nơi lưu treo thì mỗi lần đọc có thể chờ nhiều phút.
    one: Duration,
}

/// Số ảnh thử làm mẫu khi lượt chưa đọc được ảnh nào: một ảnh mẫu cũng có thể hỏng riêng nó.
const SAMPLES: u64 = 3;

const LIMITS: Limits = Limits {
    batch: 200,
    images: 2_000,
    failures: 20,
    time: Duration::from_secs(120),
    one: Duration::from_secs(15),
};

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
    /// Ảnh vừa đọc được: mẫu để biết nơi lưu còn trả lời.
    good: Option<(TenantContext, FileRow)>,
    /// Ảnh mẫu không đọc được: nơi lưu đang hỏng.
    down: bool,
    /// Khách không mở hay không ghi được ở lượt này: bỏ qua, mỗi khách tính một lỗi và không ăn vào trần của khách khác.
    closed: HashSet<TenantId>,
}

impl Run {
    fn over(&self) -> bool {
        self.down
            || self.images >= self.limits.images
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
            good: None,
            down: false,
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
                if let Err(error) = self.measure_due(tenants, sweep, (tenant, due), &mut run).await
                {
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
        sweep: &AllTenants<'_>,
        (id, due): (TenantId, Due),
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
            self.measure_old(tenants, sweep, (&tenant, id), run).await?;
        }
        Ok(())
    }

    /// Đọc và ghi kích thước của file `id` đã lưu, nếu nó còn và chưa lượt nào đo. `Err`: lỗi database của khách.
    async fn measure_old(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        (tenant, id): (&TenantContext, Uuid),
        run: &mut Run,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await?;
        let Some(mut file) = found.filter(|file| file.measured.is_none()) else { return Ok(()) };
        let one = run.limits.one;
        let size = match self.measured_soon(tenant, &file, one).await {
            Ok(size) => {
                if size.is_some() {
                    run.good = Some((tenant.clone(), file.clone()));
                }
                size
            }
            Err(error) if !self.storage_answers(tenants, sweep, run).await => {
                run.failures += 1;
                run.swept.failed += 1;
                tracing::warn!(file_id = %id, error = %error, "cannot read the size of an image");
                return Ok(());
            }
            // Nơi lưu vừa trả lời: thử lại một lần, còn lỗi thì là lỗi của riêng ảnh này, đọc lại mỗi giờ cũng không có gì.
            Err(_) => self.measured_soon(tenant, &file, one).await.unwrap_or_else(|error| {
                tracing::warn!(file_id = %id, error = %error, "an image cannot be read; its size stays unknown");
                None
            }),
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
        run.swept.done += u64::from(changed > 0);
        Ok(())
    }

    /// Như `measured`, chờ tối đa `limit`.
    async fn measured_soon(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        limit: Duration,
    ) -> Result<Option<Size>, Error> {
        match tokio::time::timeout(limit, self.measured(tenant, file)).await {
            Ok(size) => size,
            Err(_) => Err(Error::internal("the storage did not answer in time")),
        }
    }

    /// Nơi lưu còn trả lời: đọc lại được ảnh vừa đọc được trong lượt này, hay một trong những ảnh mới nhất đã biết kích thước.
    /// Có ảnh mẫu mà không đọc được ảnh nào thì đánh dấu nơi lưu hỏng; chưa có ảnh mẫu nào thì chỉ là chưa biết.
    async fn storage_answers(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        run: &mut Run,
    ) -> bool {
        let samples = match run.good.take() {
            Some(good) => vec![good],
            None => match samples(tenants, sweep).await {
                Ok(samples) => samples,
                Err(error) => {
                    tracing::warn!(error = %error, "cannot find an image to try the storage with");
                    return false;
                }
            },
        };
        run.down = !samples.is_empty();
        for (tenant, file) in samples {
            if self.measured_soon(&tenant, &file, run.limits.one).await.is_ok() {
                run.good = Some((tenant, file));
                run.down = false;
                return true;
            }
        }
        false
    }
}

/// Những ảnh mới nhất đã biết kích thước, của mọi khách.
async fn samples(
    tenants: &TenantDirectory,
    sweep: &AllTenants<'_>,
) -> Result<Vec<(TenantContext, FileRow)>, Error> {
    // tenant-scope: ảnh mẫu để thử nơi lưu, của khách nào cũng được; chỉ đọc phần đầu, không trả cho ai.
    let newest: Vec<(TenantKey, Uuid)> = sweep
        .read_latest()
        .find::<FileRow>()
        .filter(FileRow::WIDTH.is_not_null())
        .order_desc(FileRow::ID)
        .select((FileRow::TENANT_ID, FileRow::ID))
        .limit(SAMPLES)
        .all()
        .await?;
    let mut samples = Vec::new();
    for (tenant, id) in newest {
        // Khách không mở được thì ảnh của họ không nói gì về nơi lưu.
        let tenant = open_to_sweep(tenants, TenantId::from_uuid(tenant.as_uuid())).await;
        let Ok(Some(tenant)) = tenant else { continue };
        let read = tenant.db().read_latest();
        if let Some(file) = read.find::<FileRow>().filter(FileRow::ID.eq(id)).one().await? {
            samples.push((tenant, file));
        }
    }
    Ok(samples)
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
