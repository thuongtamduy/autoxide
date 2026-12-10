//! `IdempotencyStore` trên bảng `idempotency_record`.
//!
//! Mọi lần ghi (giữ chỗ, lưu, bỏ) đi qua hàng chờ của `batch`: các request đồng thời của cùng khách chung một
//! transaction ghi. Câu SQL và điều kiện rào nằm ở `batch.rs`. Key thuộc khách của request: mọi truy vấn qua
//! `tenant.db()`, handle tự lọc theo khách.

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use uuid::Uuid;

use crate::batch::{Batcher, Claim, Done, Work};
use crate::entity::IdempotencyRecord as Row;

/// Giữ một key chừng này: gửi lại trong khoảng đó nhận lại kết quả cũ.
pub(crate) const KEEP: Duration = Duration::from_hours(24);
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

/// Job dọn key đã hết hạn: chạy theo lịch trên từng database, dọn key của mọi khách trên đó
/// (index `_sweep_idx`).
pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let transaction =
            job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?.begin_write().await?;
        let removed = transaction.delete::<Row>().filter(Row::EXPIRES_AT.lt(now())).exec().await?;
        transaction.commit().await?;
        tracing::info!(removed, "expired idempotency keys removed");
        Ok(())
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

// Test ở file riêng (`*_tests.rs`): luật `raw-database` miễn file test, và `TestApp::database()` cần cho test.
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
