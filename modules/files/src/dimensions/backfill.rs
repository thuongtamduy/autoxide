//! Kích thước của ảnh lưu từ trước khi máy chủ đọc nó lúc lưu: job dọn mỗi giờ (`uploads/cleanup.rs`) đọc dần, mỗi lượt một số
//! ảnh, nên nâng cấp không phải chờ. Hai hàng, mỗi hàng một chỉ mục riêng chỉ gồm file còn việc:
//!
//! - file chưa xét (`measured` là `NULL`), theo ID;
//! - ảnh đọc lỗi (`measured` là `false`), theo giờ thử lại (`measure_again_at`).
//!
//! Đọc lỗi không bao giờ là kết luận: ổ đĩa chưa gắn cũng trả lời "không có file". Ảnh lỗi chỉ rời đầu hàng, thử lại sau
//! [`AGAIN`], nên không ảnh nào mất kích thước vì nơi lưu hỏng tạm, và không ảnh hỏng nào chặn ảnh đứng sau nó.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::{Size, is_image, record};
use crate::entity::FileRow;
use crate::service::FileService;
use crate::uploads::cleanup::{Swept, open_to_sweep};

/// Ảnh đọc lỗi được thử lại sau chừng này.
const AGAIN: Duration = Duration::from_hours(24);
/// Số lỗi ghi log từng ảnh mỗi lượt; số còn lại chỉ nằm trong tổng.
const LOGGED: u64 = 5;

/// Trần của một lượt; còn lại để lượt sau.
#[derive(Clone, Copy)]
struct Limits {
    /// Số dòng đọc mỗi lô.
    batch: u64,
    /// Số ảnh đọc nội dung.
    images: u64,
    /// Số ảnh đọc lỗi: nơi lưu đang hỏng thì không gọi nó mãi.
    failures: u64,
    /// Tính từ lúc job bắt đầu, gồm các phần dọn trước. Cộng một lần đọc vẫn ngắn hơn hạn chạy của job (chưa tới 5 phút).
    time: std::time::Duration,
    /// Một lần đọc: nơi lưu treo thì mỗi lần đọc có thể chờ nhiều phút.
    one: std::time::Duration,
}

const LIMITS: Limits = Limits {
    batch: 200,
    images: 2_000,
    failures: 200,
    time: std::time::Duration::from_secs(150),
    one: std::time::Duration::from_secs(15),
};

/// Một dòng của hàng: khách, file, loại nội dung, chiều rộng đã biết, giờ thử lại.
type Waiting = (TenantKey, Uuid, String, Option<i64>, Option<Timestamp>);

/// Việc của một khách trong lô.
#[derive(Default)]
struct Due {
    /// Không phải ảnh.
    others: Vec<Uuid>,
    /// Đã biết kích thước.
    known: Vec<Uuid>,
    images: Vec<Uuid>,
}

#[derive(Clone, Copy)]
enum Queue {
    New,
    Again,
}

/// Một lượt đang chạy.
struct Run {
    limits: Limits,
    started: Instant,
    now: Timestamp,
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
    /// Xét các file chưa được đo trên database của `sweep` (mọi khách), rồi thử lại ảnh đọc lỗi đã tới giờ, tới hết hay tới trần
    /// của một lượt. `started`: lúc job bắt đầu.
    pub(crate) async fn sweep_unmeasured(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        started: Instant,
        now: Timestamp,
    ) -> Result<Swept, Error> {
        self.sweep_unmeasured_within(tenants, sweep, started, now, LIMITS).await
    }

    async fn sweep_unmeasured_within(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        started: Instant,
        now: Timestamp,
        limits: Limits,
    ) -> Result<Swept, Error> {
        let mut run = Run {
            limits,
            started,
            now,
            swept: Swept::default(),
            images: 0,
            failures: 0,
            closed: HashSet::new(),
        };
        for queue in [Queue::New, Queue::Again] {
            self.sweep_queue(tenants, sweep, queue, &mut run).await?;
        }
        if run.failures > 0 {
            tracing::warn!(
                images = run.failures,
                "the size of some images could not be read; they are tried again in a day"
            );
        }
        Ok(run.swept)
    }

    async fn sweep_queue(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        queue: Queue,
        run: &mut Run,
    ) -> Result<(), Error> {
        let read = sweep.read_latest();
        let mut after = None::<(Option<Timestamp>, Uuid)>;
        while !run.over() {
            let page = read.find::<FileRow>().with_deleted();
            let page = match queue {
                Queue::New => {
                    let page = page.filter(FileRow::MEASURED.is_null()).order_asc(FileRow::ID);
                    match after {
                        Some((_, id)) => page.filter(FileRow::ID.gt(id)),
                        None => page,
                    }
                }
                Queue::Again => {
                    let page = page
                        .filter(FileRow::MEASURE_AGAIN_AT.lte(Some(run.now)))
                        .order_asc(FileRow::MEASURE_AGAIN_AT)
                        .order_asc(FileRow::ID);
                    match after {
                        Some((at @ Some(_), id)) => page.filter(
                            Cond::any().with(FileRow::MEASURE_AGAIN_AT.gt(at)).with(
                                Cond::all()
                                    .with(FileRow::MEASURE_AGAIN_AT.eq(at))
                                    .with(FileRow::ID.gt(id)),
                            ),
                        ),
                        _ => page,
                    }
                }
            };
            // tenant-scope: job dọn tìm file chưa đo của mọi khách trên database này.
            let rows: Vec<Waiting> = page
                .select((
                    FileRow::TENANT_ID,
                    FileRow::ID,
                    FileRow::CONTENT_TYPE,
                    FileRow::WIDTH,
                    FileRow::MEASURE_AGAIN_AT,
                ))
                .limit(run.limits.batch)
                .all()
                .await?;
            let full = rows.len() as u64 == run.limits.batch;
            after = rows.last().map(|(_, id, _, _, at)| (*at, *id));
            let mut due: HashMap<TenantId, Due> = HashMap::new();
            for (tenant, id, content_type, width, _) in rows {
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
                if run.over() {
                    break;
                }
                if let Err(error) = self.measure_due(tenants, tenant, due, run).await {
                    run.swept.failed += 1;
                    run.closed.insert(tenant);
                    tracing::warn!(tenant_id = %tenant, error = %error, "cannot read the image sizes of a tenant");
                }
            }
            if !full {
                break;
            }
        }
        Ok(())
    }

    /// `Err`: không mở được khách, hay lỗi database của khách.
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
                update.set(FileRow::MEASURED, Some(true)).filter(FileRow::MEASURED.is_null())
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
            self.measure_old(&tenant, id, run).await?;
        }
        Ok(())
    }

    /// Đọc và ghi kích thước của file `id` đã lưu, nếu nó còn và chưa lượt nào đo. `Err`: lỗi database của khách.
    async fn measure_old(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        run: &mut Run,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await?;
        let Some(mut file) = found.filter(|file| file.measured != Some(true)) else {
            return Ok(());
        };
        let mut sized = false;
        match self.measured_soon(tenant, &file, run.limits.one).await {
            Ok(size) => {
                record(&mut file, size);
                sized = size.is_some();
            }
            Err(error) => {
                run.failures += 1;
                run.swept.failed += 1;
                if run.failures <= LOGGED {
                    tracing::warn!(file_id = %id, error = %error, "cannot read the size of an image");
                }
                file.measured = Some(false);
                file.measure_again_at = Some(run.now + AGAIN);
            }
        }
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::MEASURED, file.measured)
            .set(FileRow::MEASURE_AGAIN_AT, file.measure_again_at)
            .set(FileRow::WIDTH, file.width)
            .set(FileRow::HEIGHT, file.height);
        // Câu trả lời về file vừa đổi: `ETag` cũ không còn đúng.
        if sized {
            update = update.set(FileRow::UPDATED_AT, Timestamp::now());
        }
        let waiting =
            Cond::any().with(FileRow::MEASURED.is_null()).with(FileRow::MEASURED.eq(Some(false)));
        let changed = update.filter(FileRow::ID.eq(id)).filter(waiting).exec().await?;
        transaction.commit().await?;
        run.swept.done += u64::from(changed > 0 && file.measured == Some(true));
        Ok(())
    }

    /// Như `measured`, chờ tối đa `limit`.
    async fn measured_soon(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        limit: std::time::Duration,
    ) -> Result<Option<Size>, Error> {
        match tokio::time::timeout(limit, self.measured(tenant, file)).await {
            Ok(size) => size,
            Err(_) => Err(Error::internal("the storage did not answer in time")),
        }
    }
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
