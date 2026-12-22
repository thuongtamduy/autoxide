//! Deleting old limiter rows: every `<module>_throttle` table, once an hour, by the job worker ([`purge_all`]).

use std::time::Duration;

use jiff::SignedDuration;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};

use super::Throttle;
use crate::database::Database;
use crate::error::Error;
use crate::time::Timestamp;

/// Rows are kept this long after their window started (when not blocked): longer than [`MAX_WINDOW`](super::MAX_WINDOW).
const KEEP_AFTER_WINDOW: Duration = Duration::from_secs(25 * 3600);

impl Throttle {
    /// Deletes, through `target`, the rows (all tenants) whose window started before `before` and that are no longer
    /// blocked, in batches (`DELETE_BATCH` rows per statement) until none is left (no single statement over the whole
    /// table). The kernel already does this every hour for rows older than 25 hours; call it only to keep rows for a
    /// shorter time. `target` is a write handle of `db` across every tenant: the write transaction of
    /// `job.sweep_all_tenants(&REASON)?.begin_write()`, committed afterwards. Returns the number of rows deleted.
    #[autoxide_macros::unstable_pub]
    pub async fn purge<C: crate::db::Executor + ?Sized>(
        &self,
        target: &C,
        before: Timestamp,
    ) -> Result<u64, Error> {
        let connection = &crate::db::Via::of(target);
        // tenant-scope: dọn theo hạn mọi khách, không đọc dữ liệu nào ra. Khoá chính là (tenant_id, key).
        crate::db::delete_in_batches(
            connection,
            &self.table,
            &["tenant_id", "key"],
            expired(before, Timestamp::now()),
        )
        .await
    }
}

/// Rows a window older than `before` and no longer blocked at `now`.
fn expired(before: Timestamp, now: Timestamp) -> Condition {
    Condition::all().add(Expr::col(Alias::new("window_started_at")).lt(before)).add(
        Condition::any()
            .add(Expr::col(Alias::new("locked_until")).is_null())
            .add(Expr::col(Alias::new("locked_until")).lt(now)),
    )
}

/// Purges every limiter table (`<module>_throttle`, found in the database's catalog — every module that uses
/// [`Throttle`], enabled or turned off) of `database`: rows whose window started more than 25 hours ago and that are
/// not blocked. The job worker calls it in its hourly clean-up of every database. Returns the number of rows deleted.
pub(crate) async fn purge_all(database: &Database) -> Result<u64, Error> {
    let before =
        Timestamp::now() - SignedDuration::try_from(KEEP_AFTER_WINDOW).map_err(Error::internal)?;
    let mut deleted = 0;
    for table in crate::data::helper_rows::tables_ending_in(database, "_throttle").await? {
        let throttle =
            Throttle { table, limit: 1, window: SignedDuration::ZERO, lock: SignedDuration::ZERO };
        // Một bảng lạ (module ngoài repo, khác cột) không chặn việc dọn các bảng khác. Kết nối ghi thô của kernel
        // (không transaction): mỗi lô tự commit, không giữ khoá ghi suốt cả lượt dọn.
        // tenant-scope: dọn theo hạn mọi khách của database, không đọc dữ liệu nào ra.
        match throttle.purge(&crate::db::Raw::of(database.write()), before).await {
            Ok(count) => deleted += count,
            Err(error) => {
                tracing::warn!(table = %throttle.table, error = %error, "purging a limiter table failed")
            }
        }
    }
    Ok(deleted)
}
