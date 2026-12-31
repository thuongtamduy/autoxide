//! Knowing that a command has reached the lock another one holds, without guessing by time
//! ([`TestDatabase::while_held`], [`TestDatabase::until_waiting`]).

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use autoxide_kernel::database::Database;
use sea_orm::{ConnectionTrait as _, DbBackend, Statement};

use crate::host_bridge::{asked_to_write, in_statement_scope};
use crate::{TestDatabase, TestDatabaseError};

/// How many times the wait looks, [`PAUSE`] apart, before it gives up.
const LOOKS: usize = 6_000;
const PAUSE: Duration = Duration::from_millis(5);

// Số của từng lệnh đang theo dõi; bắt đầu xa số mà `crate::statements` dùng.
static SCOPES: AtomicU64 = AtomicU64::new(1 << 63);

impl TestDatabase {
    /// Runs `command` until it waits for the lock somebody else holds, then `release` (the commit or rollback of the
    /// transaction that holds it), then `command` to its end, and returns its answer. An error when `command` ends
    /// without ever waiting: then the two were not made to overlap and the test proves nothing.
    ///
    /// `database` is the one `command` uses. How it is known to wait:
    ///
    /// - Postgres: a session of this test's database waits for a lock (a row, a key), whoever it is, so nothing else in
    ///   the test may be waiting.
    /// - SQLite: `command` has asked for the one write connection, which the holder of the lock has. A write it makes
    ///   before the one under test (the first use of an API key is recorded, for example) is where it stops: make that
    ///   write happen before.
    ///
    /// ```no_run
    /// # async fn example(test: &autoxide_testkit::TestDatabase, app: &autoxide_testkit::TestApp) {
    /// let held = app.default_tenant().db().begin_write().await.unwrap();
    /// // … lock a row on `held` …
    /// let answer = test
    ///     .while_held(app.database(), app.delete("/api/v1/notes/1").send(), async {
    ///         held.commit().await.unwrap();
    ///     })
    ///     .await
    ///     .unwrap();
    /// # }
    /// ```
    pub async fn while_held<T>(
        &self,
        database: &Database,
        command: impl Future<Output = T>,
        release: impl Future<Output = ()>,
    ) -> Result<T, TestDatabaseError> {
        let scope = SCOPES.fetch_add(1, Ordering::Relaxed);
        // `pin!`: giữ future ở một chỗ để vừa chạy nó trong `select!`, vừa chạy tiếp phần còn lại sau đó.
        let mut command = std::pin::pin!(in_statement_scope(scope, command));
        let waiting = async {
            match database.read().get_database_backend() {
                DbBackend::Postgres => self.until_waiting(database, 1).await,
                _ => until(async || Ok(asked_to_write(database, scope))).await,
            }
        };
        tokio::select! {
            _ = &mut command => {
                let problem = "the command ended without waiting for the lock".to_owned();
                return Err(TestDatabaseError(problem));
            }
            waiting = waiting => waiting?,
        }
        release.await;
        Ok(command.await)
    }

    /// Postgres only: returns once `writers` sessions of this test's database wait for a lock (a row, a key), for a test that
    /// makes several commands queue in a set order. An error when that never happens. SQLite has one writer at a time and
    /// no such queue; [`while_held`](Self::while_held) works on both.
    pub async fn until_waiting(
        &self,
        database: &Database,
        writers: usize,
    ) -> Result<(), TestDatabaseError> {
        until(async || Ok(sessions_waiting(database).await? >= writers)).await
    }
}

async fn until(
    reached: impl AsyncFn() -> Result<bool, TestDatabaseError>,
) -> Result<(), TestDatabaseError> {
    for _ in 0..LOOKS {
        if reached().await? {
            return Ok(());
        }
        tokio::time::sleep(PAUSE).await;
    }
    Err(TestDatabaseError("nobody came to wait for the lock".to_owned()))
}

async fn sessions_waiting(database: &Database) -> Result<usize, TestDatabaseError> {
    // `current_database()`: không tính test khác chạy song song trên cùng máy chủ.
    let sql = "SELECT COUNT(*) AS n FROM pg_stat_activity \
               WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let statement = Statement::from_string(DbBackend::Postgres, sql);
    let row = database.read().query_one_raw(statement).await?;
    let count: i64 = row.map(|row| row.try_get("", "n")).transpose()?.unwrap_or(0);
    Ok(usize::try_from(count).unwrap_or(0))
}
