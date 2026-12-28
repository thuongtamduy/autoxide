//! The job that carries a split / merge on (`kernel.relocate`), and what it does when the run cannot go on.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::run::TenantRelocations;
use super::store::{self, Failing, Model, Options};
use super::{RelocationKind, errors};
use crate::error::Error;
use crate::job::defer::Deferred;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobRegistration};
use crate::tenancy::TenantId;
use crate::time::Timestamp;

/// How long the job of a run may go on: a step of a large tenant takes hours.
const RUN_LIMIT: Duration = Duration::from_secs(24 * 3600);
/// How long the steps of a run may keep failing in one state while its tenants are not served, before the run is undone.
const FAILS_FOR: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);
/// How long after a run was planned a second job looks at it: past the time a run may wait ([`super::steps`]).
const LOOKS_AFTER: jiff::SignedDuration = jiff::SignedDuration::from_mins(24 * 60 + 5);
/// How long until a job that ran out of attempts, or found the run held by another party, is followed by the next look.
const AGAIN_IN: Duration = Duration::from_secs(300);

/// Job that runs run `relocation_id` to completion.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Relocate {
    pub(super) relocation_id: Uuid,
}

impl Job for Relocate {
    const KIND: &'static str = super::RELOCATE;
}

/// Runner of the job `kernel.relocate` (a control-database job).
struct RelocateRunner(Arc<TenantRelocations>);

pub(super) fn registration(service: &Arc<TenantRelocations>) -> JobRegistration {
    // Mỗi bước chạy tới khi xong, và chạy lại thì làm lại từ đầu bước: trần mặc định của một job cắt đúng những khách lớn.
    JobRegistration::new(super::RELOCATE, Arc::new(RelocateRunner(service.clone())))
        .timeout(RUN_LIMIT)
}

#[async_trait::async_trait]
impl JobHandler for RelocateRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: Relocate =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let runner = format!("job-{}", job.id);
        match self.0.run_as(payload.relocation_id, &runner, false).await {
            Ok(done) => {
                tracing::info!(relocation_id = %done.id, state = %done.state, "tenant relocation job finished");
                Ok(())
            }
            // Bên khác đang giữ lượt (lệnh, job trước): không phải lỗi, xem lại sau.
            Err(error)
                if Deferred::of(&error).is_none()
                    && error.code() == errors::in_progress("").code() =>
            {
                Err(Deferred::by(AGAIN_IN).into())
            }
            Err(error) => Err(error),
        }
    }

    /// A run that is not over keeps its tenants out of service: another job takes over, so that it goes on by itself once it can. This one
    /// stays in the dead-letter queue with what stopped it.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        let Ok(payload) = serde_json::from_value::<Relocate>(job.payload.clone()) else { return };
        if let Err(error) = self.0.look_again(payload.relocation_id).await {
            tracing::error!(relocation_id = %payload.relocation_id, code = error.code(), %error, "no job follows a split or merge that stopped; resume it by hand");
        }
    }
}

impl TenantRelocations {
    /// The jobs of run `id`, planned at `at`: one that runs it now (`now`), and one that looks at it a day later, so that a run nobody carries on
    /// (the command was closed, a job was lost) ends too.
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
        let row = self.find(id).await?;
        if !store::UNFINISHED.contains(&row.state.as_str()) {
            return Ok(());
        }
        let options = EnqueueOptions::default().run_at(
            Timestamp::now() + jiff::SignedDuration::try_from(AGAIN_IN).map_err(Error::internal)?,
        );
        let transaction = self.control().begin_write().await?;
        let connection = crate::db::Raw::of(&transaction);
        self.jobs.enqueue_database(&connection, &Relocate { relocation_id: id }, options).await?;
        Ok(transaction.commit().await?)
    }

    /// What a failed step (`error`) means for run `id`: nothing yet, or, once its steps have failed for [`FAILS_FOR`] while its tenants wait, the
    /// end of the run, which gives them back as they were. `true`: the run is over.
    //
    // Không lùi được khi dữ liệu của lượt gộp đã sang khách nhận, hay lượt đã chuyển: khi đó chỉ có đường đi tiếp.
    pub(super) async fn give_up(&self, id: Uuid, runner: &str, error: Error) -> Result<(), Error> {
        let row = self.find(id).await?;
        let mut options = Options::parse(&row.options)?;
        let undoable = [store::PLANNED, store::FROZEN, store::COPIED, store::VERIFIED]
            .contains(&row.state.as_str())
            && store::holds_tenants(&row.state, &row.options)?;
        // Hoãn không phải lỗi; mất lượt vào tay bên khác thì lượt là việc của bên đó.
        if !undoable
            || Deferred::of(&error).is_some()
            || error.code() == errors::in_progress("").code()
        {
            return Err(error);
        }
        let now = Timestamp::now();
        let failing = options.failing.take().filter(|failing| failing.state == row.state);
        match failing {
            Some(failing) if failing.since + FAILS_FOR <= now => {}
            Some(_) => return Err(error),
            None => {
                options.failing = Some(Failing { state: row.state.clone(), since: now });
                self.save_options(&row, runner, &options).await?;
                return Err(error);
            }
        }
        let kind = Self::spec_of(&row)?.kind;
        if kind == RelocationKind::Merge && self.merged_already(&row).await? {
            return Err(error);
        }
        self.fail(&row, runner, kind, error).await
    }

    /// Whether the rows of merge `row` are at the receiving tenant.
    async fn merged_already(&self, row: &Model) -> Result<bool, Error> {
        let receiving = TenantId::from_uuid(row.target_tenant_id.unwrap_or_default());
        let tenant = self.registry.tenant(receiving).await?;
        Ok(super::combine::committed_at(tenant.database(), receiving, row.id).await?.is_some())
    }
}
