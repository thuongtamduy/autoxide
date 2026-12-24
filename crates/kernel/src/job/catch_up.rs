//! Catching up with events a module was not handed while it was off (`Manifest::after_missed_events`).
//!
//! Events are not kept for a module that is off, nor delivered to it later: the outbox is cleaned on its usual schedule
//! whatever modules are off. What the module gets instead is ONE job of the kind it names, for each tenant that had an
//! event meanwhile, to compare its state with the current one.
//!
//! - The event dispatcher queues that job in the transaction that marks the event delivered without the module
//!   (`event/dispatcher`), so "skipped" and "will catch up" are saved together or not at all. The event itself may be
//!   deleted later: nothing reads it again.
//! - The job waits by itself while the module is off: nobody claims a job of a module turned off on the server
//!   (retention jobs aside), and a plan that lacks the module, or holds it read-only, puts the job off (`Gate`).
//! - At most one such job waits per tenant ([`KEY`]). The job gives the key up as it starts ([`CatchUp`]): an event
//!   skipped from then on queues another job, while the change behind an event skipped before was committed before the
//!   module's runner reads anything.

use std::sync::Arc;

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::Value;

use super::{EnqueueOptions, JobContext, JobHandler, JobQueue, table_name};
use crate::error::Error;
use crate::tenancy::TenantId;

/// The unique key of the waiting job.
const KEY: &str = "kernel:missed_events";

/// Queues job `kind` of `module` for `tenant`, unless one waits already. `connection`: the transaction that records
/// that `module` was not handed an event.
pub(crate) async fn queue<C: ConnectionTrait>(
    connection: &C,
    module: &'static str,
    kind: &'static str,
    tenant: TenantId,
) -> Result<(), Error> {
    let options = EnqueueOptions::default().unique_while_pending(KEY);
    JobQueue::new(module).enqueue_value(connection, tenant, kind, Value::Null, options).await?;
    Ok(())
}

/// The runner of the kind a module names in `Manifest::after_missed_events`: gives [`KEY`] up, then runs `inner`.
pub(crate) struct CatchUp {
    pub(crate) inner: Arc<dyn JobHandler>,
    pub(crate) module: &'static str,
}

#[async_trait::async_trait]
impl JobHandler for CatchUp {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Bỏ khoá và commit TRƯỚC khi bên chạy đọc gì: event bị bỏ qua từ lúc này xếp được job mới; event bị bỏ qua trước
        // đó thì thay đổi của nó đã commit, nên bên chạy thấy. Job cùng loại nhưng do module tự xếp mang khoá khác: không
        // đụng.
        if let Some(tenant) = &job.tenant {
            let release = Query::update()
                .table(Alias::new(table_name(self.module)))
                .value(Alias::new("unique_key"), Option::<String>::None)
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                .and_where(Expr::col(Alias::new("id")).eq(job.id))
                .and_where(Expr::col(Alias::new("unique_key")).eq(KEY))
                .to_owned();
            job.database.write().execute(&release).await?;
        }
        self.inner.run(job).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        self.inner.gave_up(job, error).await;
    }
}
