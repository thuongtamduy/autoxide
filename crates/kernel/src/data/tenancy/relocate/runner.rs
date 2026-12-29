//! The job that carries a split / merge on (`kernel.relocate`), and the jobs that follow it while the run is not over.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::run::{Drain, TenantRelocations};
use super::{errors, store};
use crate::error::Error;
use crate::job::defer::Deferred;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobRegistration};
use crate::tenancy::moves::job_runner;
use crate::time::Timestamp;

/// How long one try of the job may run, besides the wait for the queues to drain: copying is one transaction, and one cut
/// off starts again from nothing.
const JOB_LIMIT: Duration = Duration::from_hours(24);
/// How long after a run was planned a second job looks at it: past the time a run may wait before it freezes its tenants
/// ([`super::steps`]).
const LOOKS_AFTER: jiff::SignedDuration = jiff::SignedDuration::from_mins(24 * 60 + 5);
/// How long until the next look at a run that is not over: its job is out of tries, or another party holds it.
const AGAIN_IN: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

/// Job that runs run `relocation_id` to completion.
#[derive(Debug, Serialize, Deserialize)]
struct Relocate {
    relocation_id: Uuid,
}

impl Job for Relocate {
    const KIND: &'static str = super::RELOCATE;
}

/// Runner of the job `kernel.relocate` (a control-database job).
struct RelocateRunner(Arc<TenantRelocations>);

pub(super) fn registration(service: &Arc<TenantRelocations>) -> JobRegistration {
    JobRegistration::new(super::RELOCATE, Arc::new(RelocateRunner(service.clone())))
        .timeout(JOB_LIMIT + service.drain)
}

#[async_trait::async_trait]
impl JobHandler for RelocateRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: Relocate =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        match self.0.run_as(payload.relocation_id, &job_runner(job), Drain::Yields).await {
            Ok(done) => {
                tracing::info!(relocation_id = %done.id, state = %done.state, "tenant relocation job finished");
                Ok(())
            }
            // Bên khác đang giữ lượt (lệnh, job trước): không phải lỗi, không mất lượt thử; xem lại sau.
            Err(error) if errors::is_held(&error) && Deferred::of(&error).is_none() => {
                Err(Deferred::until(Timestamp::now() + AGAIN_IN).into())
            }
            Err(error) => Err(error),
        }
    }

    /// The job is out of tries (its last one failed or ran out of time, or the worker stopped during it): the run ends if
    /// it can, so its tenants do not stay out of service. One that is still not over gets another job, so that it goes on by
    /// itself once it can; this one stays in the dead-letter queue with what stopped it.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Ok(payload) = serde_json::from_value::<Relocate>(job.payload.clone()) else { return };
        let id = payload.relocation_id;
        // Xếp job kế TRƯỚC: móc này có trần thời gian, đích không trả lời thì nó bị cắt giữa chừng. Lượt kết thúc rồi thì job
        // đó không làm gì.
        let mut followed = self.0.look_again(id).await;
        self.0.give_up(id, &job_runner(job), error).await;
        if followed.is_err() {
            followed = self.0.look_again(id).await;
        }
        if let Err(error) = followed {
            tracing::error!(relocation_id = %id, error = %error, "no job follows a tenant relocation that is not over: resume or cancel it");
        }
    }
}

impl TenantRelocations {
    /// The jobs of run `id`, planned at `at`, in the transaction that saves it: one that runs it (`now`), and one that
    /// looks at it a day later, so that a run nobody carries on (the command was closed, a job was lost) ends too.
    pub(super) async fn enqueue_run(
        &self,
        transaction: &sea_orm::DatabaseTransaction,
        id: Uuid,
        at: Timestamp,
        now: bool,
    ) -> Result<(), Error> {
        let later = EnqueueOptions::default().run_at(at + LOOKS_AFTER);
        for options in now.then(EnqueueOptions::default).into_iter().chain([later]) {
            let connection = crate::db::Raw::of(transaction);
            self.jobs
                .enqueue_database(&connection, &Relocate { relocation_id: id }, options)
                .await?;
        }
        Ok(())
    }

    async fn look_again(&self, id: Uuid) -> Result<(), Error> {
        if !store::UNFINISHED.contains(&self.find(id).await?.state.as_str()) {
            return Ok(());
        }
        let transaction = self.control().begin_write().await?;
        self.enqueue_look(&transaction, id).await?;
        Ok(transaction.commit().await?)
    }

    /// A job that carries run `id` on in a few minutes, in `transaction`.
    pub(super) async fn enqueue_look(
        &self,
        transaction: &sea_orm::DatabaseTransaction,
        id: Uuid,
    ) -> Result<(), Error> {
        let options = EnqueueOptions::default().run_at(Timestamp::now() + AGAIN_IN);
        let connection = crate::db::Raw::of(transaction);
        self.jobs.enqueue_database(&connection, &Relocate { relocation_id: id }, options).await?;
        Ok(())
    }
}
