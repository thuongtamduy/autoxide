//! Events of a tenant about a row of the control database (`kernel_tenants`, `kernel_tenant_domains`), recorded
//! in the transaction that changes the row: the change and its event exist together or not at all, whatever the
//! state of the tenant's own database.
//!
//! - The event belongs to the tenant (its audit log, its webhooks), so it ends in `kernel_events` of the tenant's
//!   database. A tenant on `main` lives in the control database: the event is written there directly.
//! - A tenant on another placement: the transaction puts a job of the control database on the queue, carrying the
//!   event as it happened (id, actor, time, request). The job `kernel.record_tenant_event` writes it to the
//!   tenant's database. The id is fixed, so running it twice records it once; a placement that does not answer is
//!   tried again for days.
//! - An event for a tenant whose data is gone (deleted, abandoned) is dropped.

use std::sync::Arc;

use serde::Serialize;

use super::admin::{TenantRow, plane};
use super::{DatabaseRegistry, MAIN_PLACEMENT, PlacementId, TenantId, TenantStatus};
use crate::db::{Access, Queries, Raw, Tx};
use crate::error::Error;
use crate::event::{Actor, Event, Outbox, PreparedEvent};
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration};

/// Job kind that writes an owed event to the tenant's database.
pub(crate) const RECORD_TENANT_EVENT: &str = "kernel.record_tenant_event";

/// Runs before the job goes to the dead-letter queue: the wait between runs grows to an hour, so several days.
const MAX_ATTEMPTS: i32 = 200;

/// Records events of tenants from transactions of the control database. Cheap to clone.
#[derive(Clone)]
pub(crate) struct ControlEvents {
    registry: DatabaseRegistry,
    outbox: Outbox,
    jobs: JobQueue,
}

/// Payload of [`RECORD_TENANT_EVENT`].
#[derive(Serialize)]
struct RecordTenantEvent {
    event: PreparedEvent,
}

impl Job for RecordTenantEvent {
    const KIND: &'static str = RECORD_TENANT_EVENT;
}

impl ControlEvents {
    pub(crate) fn new(registry: DatabaseRegistry, outbox: Outbox) -> Self {
        ControlEvents { registry, outbox, jobs: JobQueue::new(crate::builtin::NAME) }
    }

    /// Records `event` of tenant `tenant`, caused by `actor`, about `subject`, in `transaction` of the control
    /// database: the one that makes the change. No network and no other database.
    pub(crate) async fn record<A: Access, E: Event>(
        &self,
        transaction: &Tx<A>,
        tenant: TenantId,
        actor: Actor,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let event = self.outbox.prepare(tenant, actor, Some(subject), event, None)?;
        match home(transaction, tenant).await? {
            Some(MAIN_PLACEMENT) => {
                self.outbox.write(&Raw::of(&transaction.transaction), event, false).await
            }
            Some(_) => {
                let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
                let connection = &Raw::of(&transaction.transaction);
                self.jobs
                    .enqueue_database(connection, &RecordTenantEvent { event }, options)
                    .await?;
                Ok(())
            }
            // Dòng của khách đã mất dữ liệu không đổi được nữa (API từ chối), nên không có gì để ghi.
            None => Ok(()),
        }
    }

    /// The runner of [`RECORD_TENANT_EVENT`].
    pub(crate) fn registration(&self) -> JobRegistration {
        JobRegistration::new(RECORD_TENANT_EVENT, Arc::new(self.clone()))
    }

    /// Where `tenant` is now, as committed: the control database decides, never a cached context.
    async fn home_now(&self, tenant: TenantId) -> Result<Option<PlacementId>, Error> {
        home(&plane(self.registry.control()).read_latest(), tenant).await
    }
}

/// The placement that keeps the data of `tenant`, from its row; `None`: it keeps no data any more.
async fn home(handle: &impl Queries, tenant: TenantId) -> Result<Option<PlacementId>, Error> {
    let row = handle.find::<TenantRow>().filter(TenantRow::ID.eq(tenant.as_uuid())).one().await?;
    Ok(row
        .filter(|row| !TenantStatus::parse(&row.status).is_some_and(TenantStatus::is_final))
        .map(|row| PlacementId::from_uuid(row.placement_id)))
}

#[async_trait::async_trait]
impl JobHandler for ControlEvents {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let event = job.payload.get("event").cloned().unwrap_or_default();
        let event: PreparedEvent = serde_json::from_value(event).map_err(Error::internal)?;
        let tenant = TenantId::from_uuid(event.tenant_id);
        if let Some(placement) = self.home_now(tenant).await? {
            // Mở database trước, rồi mới hỏi lại: mở kết nối có thể mất vài giây, đủ để khách bị xoá hẳn; ghi vào khi đó
            // là để lại dữ liệu của một khách không còn.
            let database = self.registry.placement_database(placement).await?;
            if self.home_now(tenant).await?.is_some() {
                return self.outbox.write(&Raw::of(database.write()), event, true).await;
            }
        }
        tracing::info!(tenant_id = %tenant, "event dropped: its tenant no longer keeps data");
        Ok(())
    }
}
