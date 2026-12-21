//! The jobs a running [`Worker`](super::Worker) holds, so a stop that cannot wait for them makes them due again.
//!
//! A job task stopped in the middle (the program shuts down and its deadline passed) never writes its result: its row
//! stays claimed until the lease ends (5 minutes), and nobody runs it meanwhile — a placement migration cut off this
//! way leaves the placement `migrating` for that long. [`Running::cut_off`] stops the tasks and ends their leases at
//! once. The run still counts, like any run a stopped process did not finish: a job cut off at every attempt reaches
//! the dead-letter queue instead of running forever.

// `JoinSet` chỉ trả `Id` của task, không trả job: giữ bảng `Id` → job để biết job nào bị cắt ngang.
use std::collections::HashMap;
use std::future::Future;

use tokio::task::{Id, JoinError, JoinSet};
use uuid::Uuid;

use super::execute::end_lease;
use crate::database::Database;

/// A job a task runs: where its row is.
struct Held {
    database: Database,
    table: String,
    id: Uuid,
    kind: String,
}

/// The job tasks of [`Worker::run`](super::Worker::run).
#[derive(Default)]
pub(super) struct Running {
    tasks: JoinSet<()>,
    held: HashMap<Id, Held>,
}

impl Running {
    /// Starts `task`, which runs job `id` of kind `kind` from table `table` on `database`.
    pub(super) fn spawn(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
        database: &Database,
        table: String,
        id: Uuid,
        kind: String,
    ) {
        // Job chạy theo giờ của lượt chạy sinh ra nó (đồng hồ của test, `Timestamp::now`).
        let task = self.tasks.spawn(crate::time::carry(task)).id();
        self.held.insert(task, Held { database: database.clone(), table, id, kind });
    }

    /// Forgets the tasks that already ended, without waiting.
    pub(super) fn reap(&mut self) {
        while let Some(result) = self.tasks.try_join_next_with_id() {
            self.ended(result);
        }
    }

    /// Waits for a task to end; `None` when none is running.
    pub(super) async fn next(&mut self) -> Option<()> {
        let result = self.tasks.join_next_with_id().await?;
        self.ended(result);
        Some(())
    }

    fn ended(&mut self, result: Result<(Id, ()), JoinError>) {
        match result {
            Ok((id, ())) => {
                self.held.remove(&id);
            }
            Err(error) => {
                self.held.remove(&error.id());
                tracing::error!(error = %error, "a job task ended abnormally");
            }
        }
    }

    /// Stops the tasks still running and ends the leases of their jobs, so they are due again at once (the run
    /// counts). Only jobs `worker` still holds change: a task that wrote its result just before being stopped, or
    /// whose job another worker took over, changes nothing.
    pub(super) async fn cut_off(mut self, worker: &str) {
        self.tasks.abort_all();
        while let Some(result) = self.tasks.join_next_with_id().await {
            match result {
                Ok((id, ())) => {
                    self.held.remove(&id);
                }
                // Bị dừng (hay panic): còn trong `held`, hết lease bên dưới — điều kiện `claimed_by` của `end_lease`
                // không cho đụng job đã ghi kết quả.
                Err(error) if error.is_cancelled() => {}
                Err(error) => tracing::error!(error = %error, "a job task ended abnormally"),
            }
        }
        for Held { database, table, id, kind } in self.held.into_values() {
            match end_lease(&database, &table, worker, id).await {
                Ok(true) => tracing::warn!(
                    job_id = %id,
                    kind = %kind,
                    "job stopped by the shutdown; due again now"
                ),
                Ok(false) => {}
                Err(error) => tracing::error!(
                    job_id = %id,
                    kind = %kind,
                    error = %error,
                    "cannot end the lease of a job stopped by the shutdown; it runs again once the lease ends"
                ),
            }
        }
    }
}
