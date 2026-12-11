//! `IdempotencyStore` trên bảng `idempotency_record`.
//!
//! Mọi lần ghi (giữ chỗ, lưu, bỏ) đi qua hàng chờ của `batch`: các request đồng thời của cùng khách chung một
//! transaction ghi. Câu SQL và điều kiện rào nằm ở `batch.rs`. Key thuộc khách của request: mọi truy vấn qua
//! `tenant.db()`, handle tự lọc theo khách.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use uuid::Uuid;

use crate::batch::{Batcher, Claim, Done, Work};
use crate::entity::IdempotencyRecord as Row;

/// Số ngày giữ một key: gửi lại trong khoảng đó nhận lại kết quả cũ. Một nguồn: `KEEP` (ghi `expires_at`) và thời hạn
/// lưu khai ở `Manifest::retention` đều suy từ số này.
pub(crate) const KEEP_DAYS: u32 = 1;
/// `KEEP_DAYS` dưới dạng khoảng thời gian.
pub(crate) const KEEP: Duration = Duration::from_hours(24 * KEEP_DAYS as i64);
/// Loại job dọn key hết hạn (cũng là tên lịch).
pub(crate) const CLEANUP: &str = "idempotency.cleanup";

/// Dọn mỗi giờ.
pub(crate) fn cleanup_schedule() -> Schedule {
    Schedule::new(CLEANUP, CLEANUP, std::time::Duration::from_secs(3600))
}

// Store không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi. Nó chỉ giữ hàng chờ ghi.
#[derive(Default)]
pub(crate) struct Store {
    batcher: Batcher,
}

impl Store {
    async fn changed(&self, tenant: &TenantContext, work: Work) -> Result<bool, Error> {
        match self.batcher.submit(tenant, work).await? {
            Done::Changed(changed) => Ok(changed),
            Done::Begin(_) => Err(Error::internal("idempotency store answered the wrong job")),
        }
    }
}

#[autoxide_kernel::async_trait]
impl IdempotencyStore for Store {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        let work = Work::Begin {
            scope: scope.to_owned(),
            key: key.to_owned(),
            fingerprint: fingerprint.to_owned(),
            locked_until,
        };
        let Done::Begin(claim) = self.batcher.submit(tenant, work).await? else {
            return Err(Error::internal("idempotency store answered the wrong job"));
        };
        Ok(match claim {
            Claim::Started(id) => Begin::Started { id },
            Claim::InProgress => Begin::InProgress,
            Claim::Mismatch => Begin::Mismatch,
            Claim::Stored(row) => Begin::Replay(stored(*row)?),
        })
    }

    async fn complete(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        self.changed(tenant, Work::Complete { id, response }).await
    }

    async fn abandon(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        self.changed(tenant, Work::Abandon { id }).await
    }
}

/// Response đã lưu trong dòng `row` (dòng có kết quả).
fn stored(row: Row) -> Result<StoredResponse, Error> {
    let headers = row
        .headers
        .as_deref()
        .map(serde_json::from_str::<Vec<(String, String)>>)
        .transpose()
        .map_err(Error::internal)?
        .unwrap_or_default();
    let status = row.status.ok_or_else(|| Error::internal("idempotency row has no result"))?;
    let status = u16::try_from(status).map_err(Error::internal)?;
    Ok(StoredResponse::new(status, headers, row.body.unwrap_or_default()))
}

/// Số key xoá trong một transaction của job dọn: transaction ghi ngắn, không giữ khoá ghi (SQLite chỉ có một bên ghi)
/// lâu khi tồn đọng nhiều key hết hạn.
const CLEANUP_BATCH: u64 = 1000;

/// Job dọn key đã hết hạn: chạy theo lịch trên từng database, dọn key của mọi khách trên đó
/// (index `_sweep_idx`), từng lô `CLEANUP_BATCH` key, mỗi lô một transaction, lặp tới hết.
pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let removed = remove_expired(job, now(), CLEANUP_BATCH).await?;
        metrics::counter!("idempotency_records_removed_total").increment(removed);
        tracing::info!(removed, "expired idempotency keys removed");
        Ok(())
    }
}

/// Xoá key hết hạn trước `cutoff`, mỗi lô tối đa `batch` key; trả tổng số đã xoá. `cutoff` cố định cho cả lượt: key
/// hết hạn dần trong lúc dọn thì để lượt sau, nên vòng lặp luôn dừng.
async fn remove_expired(job: &JobContext, cutoff: Timestamp, batch: u64) -> Result<u64, Error> {
    let mut removed = 0;
    loop {
        let transaction =
            job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?.begin_write().await?;
        // Chọn ID của một lô theo index `_sweep_idx` (không kéo thân response), rồi xoá đúng các dòng đó.
        let ids: Vec<Uuid> = transaction
            .find::<Row>()
            .filter(Row::EXPIRES_AT.lt(cutoff))
            .select((Row::ID,))
            .order_asc(Row::EXPIRES_AT)
            .limit(batch)
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        if ids.is_empty() {
            transaction.rollback().await?;
            return Ok(removed);
        }
        let full = ids.len() as u64 >= batch;
        removed += transaction.delete::<Row>().filter(Row::ID.is_in(ids)).exec().await?;
        transaction.commit().await?;
        if !full {
            return Ok(removed);
        }
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

// Test ở file riêng (`*_tests.rs`): luật `raw-database` miễn file test, và `TestApp::database()` cần cho test.
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod cleanup_tests;
