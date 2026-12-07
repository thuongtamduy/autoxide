//! The jobs a running [`Worker`](super::Worker) holds, so a stop that cannot wait for them returns them to the queue.
//!
//! A job task stopped in the middle (the program shuts down and its deadline passed) never writes its result: its row
//! stays claimed until the lease ends (5 minutes), and nobody runs it meanwhile — a placement migration cut off this
//! way leaves the placement `migrating` for that long. [`Running::cut_off`] stops the tasks and puts their jobs back
//! at once, the run not counted (being stopped is not a failure of the job).

// `JoinSet` chỉ trả `Id` của task, không trả job: giữ bảng `Id` → job để biết job nào bị cắt ngang.
use std::collections::HashMap;
use std::future::Future;

use jiff::SignedDuration;
use tokio::task::{Id, JoinError, JoinSet};

use super::ClaimedJob;
use super::execute::put_back_after;
use crate::database::Database;

/// A job a task runs: where its row is.
struct Held {
    database: Database,
    table: String,
    job: ClaimedJob,
}

/// The job tasks of [`Worker::run`](super::Worker::run).
#[derive(Default)]
pub(super) struct Running {
    tasks: JoinSet<()>,
    held: HashMap<Id, Held>,
}

impl Running {
    /// Starts `task`, which runs `job` of table `table` on `database`.
    pub(super) fn spawn(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
        database: &Database,
        table: String,
        job: ClaimedJob,
    ) {
        let id = self.tasks.spawn(task).id();
        self.held.insert(id, Held { database: database.clone(), table, job });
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

    /// Stops the tasks still running and puts their jobs back in the queue, due now, the run not counted. Only
    /// jobs `worker` still holds go back: a task that wrote its result just before being stopped, or whose job
    /// another worker took over, changes nothing.
    pub(super) async fn cut_off(mut self, worker: &str) {
        self.tasks.abort_all();
        while let Some(result) = self.tasks.join_next_with_id().await {
            match result {
                Ok((id, ())) => {
                    self.held.remove(&id);
                }
                // Bị dừng: còn trong `held`, trả về hàng đợi bên dưới.
                Err(error) if error.is_cancelled() => {}
                Err(error) => {
                    self.held.remove(&error.id());
                    tracing::error!(error = %error, "a job task ended abnormally");
                }
            }
        }
        for Held { database, table, job } in self.held.into_values() {
            match put_back_after(&database, &table, worker, &job, SignedDuration::ZERO).await {
                Ok(()) => tracing::warn!(
                    job_id = %job.id,
                    kind = %job.kind,
                    "job stopped by the shutdown; put back in the queue"
                ),
                Err(error) => tracing::error!(
                    job_id = %job.id,
                    kind = %job.kind,
                    error = %error,
                    "cannot put back a job stopped by the shutdown; it runs again once its lease ends"
                ),
            }
        }
    }
}
