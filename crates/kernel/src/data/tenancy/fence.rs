//! Committing at one database only while something still holds at the control database.

use std::time::Duration;

use sea_orm::{ConnectionTrait as _, DatabaseTransaction, DbBackend};

use crate::database::{Database, idle_limit};
use crate::error::Error;

/// How long the control side may stay idle between the check and the commit when
/// `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` sets no limit.
const IDLE: Duration = Duration::from_secs(60);

/// A transaction about to commit, and the transaction on the control database that holds what it depends on until it has:
/// one transaction when they are the same database.
//
// Bên này có thể bị treo ở bất kỳ câu nào giữa lúc kiểm và lúc commit (máy ảo dừng, tiến trình bị SIGSTOP). Khoá ở database
// điều khiển chỉ có nghĩa khi `target` không sống lâu hơn nó: Postgres cắt phiên rỗi giữa transaction, khoá mất, bên khác
// làm tiếp, rồi bên này tỉnh lại và commit một `target` không có trần. Nên `target` phải chết trước:
//
// - đích Postgres: trần rỗi của đích bằng nửa trần của bên điều khiển, đặt TRƯỚC khi khoá — đồng hồ của đích chạy trước;
// - đích SQLite: không có trần nào cắt được nó, nên bên điều khiển không được có trần: khoá còn chừng nào tiến trình còn.
//   (Tiến trình chết thì cả hai cùng mất.)
// - điều khiển SQLite: khoá ghi còn tới khi tiến trình nhả, không có trần.
pub(in crate::data::tenancy) struct Fence {
    target: DatabaseTransaction,
    control: Option<DatabaseTransaction>,
}

impl Fence {
    /// `at_control`: `target` is on the control database, asked before it opened (SQLite has one write connection).
    pub(in crate::data::tenancy) async fn open(
        control: &Database,
        target: DatabaseTransaction,
        at_control: bool,
    ) -> Result<Self, Error> {
        if at_control {
            return Ok(Fence { target, control: None });
        }
        let limit = control.idle_limit().unwrap_or(IDLE);
        let ends = target.get_database_backend() == DbBackend::Postgres;
        if ends {
            idle_limit(&target, Some(limit / 2)).await?;
        }
        let lock = control.begin_write().await?;
        // Đặt thẳng ở đây, không dựa vào trần lúc kết nối: bộ gộp kết nối (pgbouncer) hay cấu hình của role có thể đổi nó.
        idle_limit(&lock, ends.then_some(limit)).await?;
        Ok(Fence { target, control: Some(lock) })
    }

    /// Where to check, and lock, what the commit depends on.
    pub(in crate::data::tenancy) fn at_control(&self) -> &DatabaseTransaction {
        self.control.as_ref().unwrap_or(&self.target)
    }

    /// Commits. What was written at the control database commits after the target; its failure is only logged, the target
    /// has committed by then.
    pub(in crate::data::tenancy) async fn commit(self) -> Result<(), Error> {
        self.target.commit().await?;
        if let Some(control) = self.control
            && let Err(error) = control.commit().await
        {
            tracing::warn!(error = %error, "the control side of a fenced commit did not commit");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, ConfigReader, ConfigSource};
    use autoxide_testkit::TestDatabase;

    async fn connect(url: &str, seconds: &str) -> Database {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", url),
            ("AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS", seconds),
        ]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap()
    }

    // Trần rỗi của `transaction`, mili giây; `None`: SQLite, không có.
    async fn limit(transaction: &DatabaseTransaction) -> Option<i64> {
        if transaction.get_database_backend() != DbBackend::Postgres {
            return None;
        }
        let sql = "SELECT setting::bigint AS ms FROM pg_settings \
                   WHERE name = 'idle_in_transaction_session_timeout'";
        let statement = sea_orm::Statement::from_string(DbBackend::Postgres, sql);
        let row = transaction.query_one_raw(statement).await.unwrap().unwrap();
        Some(row.try_get("", "ms").unwrap())
    }

    // Đích Postgres luôn chết trước khoá ở database điều khiển, với mọi cấu hình; đích SQLite không có trần nên khoá cũng
    // không. Bản SQLite của test: cả hai không có trần, và khoá là chính transaction ghi.
    #[tokio::test]
    async fn the_target_never_outlives_the_lock() {
        TestDatabase::run(async |test| {
            for (seconds, ms) in [("0", 60_000), ("1", 1_000), ("90", 90_000)] {
                let control = connect(test.url(), seconds).await;
                let postgres = control.write().get_database_backend() == DbBackend::Postgres;
                let file = std::env::temp_dir()
                    .join(format!("autoxide-fence-{}.db", uuid::Uuid::now_v7()));
                let other = connect(&format!("sqlite://{}?mode=rwc", file.display()), "0").await;
                let target = other.begin_write().await.unwrap();
                let fence = Fence::open(&control, target, false).await.unwrap();
                assert_eq!(limit(fence.at_control()).await, postgres.then_some(0), "{seconds}");
                fence.commit().await.unwrap();
                drop(other);
                std::fs::remove_file(&file).unwrap();
                if !postgres {
                    continue;
                }
                // Database riêng hay không thì transaction cũng riêng: đủ để xem hai trần.
                let target = control.begin_write().await.unwrap();
                crate::database::unbounded(&target).await.unwrap();
                let fence = Fence::open(&control, target, false).await.unwrap();
                assert_eq!(limit(&fence.target).await, Some(ms / 2), "{seconds}");
                assert_eq!(limit(fence.at_control()).await, Some(ms), "{seconds}");
                fence.commit().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
}
