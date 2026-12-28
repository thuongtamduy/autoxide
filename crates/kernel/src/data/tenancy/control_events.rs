//! Events of a tenant about a row of the control database (`kernel_tenants`, `kernel_tenant_domains`), recorded
//! in the transaction that changes the row: the change and its event exist together or not at all, whatever the
//! state of the tenant's own database.
//!
//! - The event belongs to the tenant (its audit log, its webhooks), so it ends in `kernel_events` of the tenant's
//!   database. A tenant on `main` lives in the control database: the event is written there directly.
//! - A tenant on another placement: the transaction puts a job of the control database on the queue, carrying the
//!   event as it happened (id, actor, time, request). The job `kernel.record_tenant_event` writes it to the
//!   tenant's database, wherever the tenant lives by then. The id is fixed, so running it twice on one database records it once (only a
//!   crash right after the write, then a merge before the next run, delivers it twice: once from each tenant); a
//!   placement that does not answer is tried again for days, a tenant being moved is waited for.
//! - A tenant merged into another one by then: its data, audit log included, went there, and so does the event. An
//!   event for a tenant whose data is gone (deleted, abandoned) is dropped.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use super::admin::{TenantRow, plane};
use super::relocate::received_from;
use super::{DatabaseRegistry, MAIN_PLACEMENT, PlacementId, TenantId, TenantStatus};
use crate::db::{Access, Queries, Raw, Tx};
use crate::error::Error;
use crate::event::{Actor, Event, Outbox, PreparedEvent};
use crate::job::defer::Deferred;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration};

/// Job kind that writes an owed event to the tenant's database.
pub(crate) const RECORD_TENANT_EVENT: &str = "kernel.record_tenant_event";

/// Runs before the job goes to the dead-letter queue: the wait between runs grows to an hour, so several days.
const MAX_ATTEMPTS: i32 = 200;
/// A tenant being moved is looked at again after this long (does not count as a run).
const MOVING_WAIT: Duration = Duration::from_secs(30);
/// At most this many merges are followed from one event.
const MAX_MERGES: usize = 32;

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

/// Where a tenant's data is, from its row.
enum Home {
    At(PlacementId),
    Moving,
    /// Its data is with the tenant it was merged into.
    Merged,
    /// The tenant keeps no data any more.
    Gone,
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
        // Đọc không khoá dòng khách: lượt dời chờ mọi máy chủ thấy trạng thái `moving` rồi mới chép, như với mọi lần
        // ghi khác của khách; khoá thêm ở đây chỉ tạo thứ tự khoá ngược với lượt tách / gộp (tên miền rồi khách).
        match home(transaction, tenant).await? {
            Home::At(MAIN_PLACEMENT) => {
                self.outbox.write(&Raw::of(&transaction.transaction), event, false).await
            }
            Home::At(_) | Home::Moving => {
                let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
                let connection = &Raw::of(&transaction.transaction);
                self.jobs
                    .enqueue_database(connection, &RecordTenantEvent { event }, options)
                    .await?;
                Ok(())
            }
            // Dòng của khách đã mất hay đã gộp không đổi được nữa (API từ chối), nên không có gì để ghi.
            Home::Merged | Home::Gone => Ok(()),
        }
    }

    /// The runner of [`RECORD_TENANT_EVENT`].
    pub(crate) fn registration(&self) -> JobRegistration {
        JobRegistration::new(RECORD_TENANT_EVENT, Arc::new(self.clone()))
    }

    /// Where `tenant` is now, as committed: the control database decides, never a cached context.
    async fn home_now(&self, tenant: TenantId) -> Result<Home, Error> {
        home(&plane(self.registry.control()).read_latest(), tenant).await
    }

    /// The tenant that keeps the data of `tenant` now: itself, or the one it was merged into, however many merges on.
    async fn heir(&self, tenant: TenantId) -> Result<(TenantId, Home), Error> {
        let mut current = tenant;
        for _ in 0..MAX_MERGES {
            let home = self.home_now(current).await?;
            if !matches!(home, Home::Merged) {
                return Ok((current, home));
            }
            // Gộp là lượt cuối của một khách và sổ trả lượt mới nhất trước, nên dòng đầu là khách nhận.
            let moved = received_from(self.registry.control(), current, None, MAX_MERGES).await?;
            let Some(next) = moved.first() else {
                return Err(Error::internal(format!("tenant {current} was merged, into no one")));
            };
            current = *next;
        }
        Err(Error::internal(format!("tenant {tenant} was merged more than {MAX_MERGES} times")))
    }
}

async fn home(handle: &impl Queries, tenant: TenantId) -> Result<Home, Error> {
    let row = handle.find::<TenantRow>().filter(TenantRow::ID.eq(tenant.as_uuid())).one().await?;
    let Some(row) = row else { return Ok(Home::Gone) };
    Ok(match TenantStatus::parse(&row.status) {
        Some(TenantStatus::Moving) => Home::Moving,
        Some(TenantStatus::Merged) => Home::Merged,
        Some(status) if status.is_final() => Home::Gone,
        _ => Home::At(PlacementId::from_uuid(row.placement_id)),
    })
}

#[async_trait::async_trait]
impl JobHandler for ControlEvents {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let event = job.payload.get("event").cloned().unwrap_or_default();
        let mut event: PreparedEvent = serde_json::from_value(event).map_err(Error::internal)?;
        let (tenant, home) = self.heir(TenantId::from_uuid(event.tenant_id)).await?;
        event.tenant_id = tenant.as_uuid();
        let placement = match home {
            Home::At(placement) => placement,
            Home::Moving | Home::Merged => return Err(Deferred::by(MOVING_WAIT).into()),
            Home::Gone => {
                tracing::info!(tenant_id = %tenant, "event dropped: its tenant no longer keeps data");
                return Ok(());
            }
        };
        // Mở database trước, rồi mới hỏi lại chỗ ở của khách: mở kết nối có thể mất vài giây, đủ để một lượt dời bắt
        // đầu; ghi vào chỗ cũ khi đó là mất event.
        let database = self.registry.placement_database(placement).await?;
        match self.home_now(tenant).await? {
            Home::At(now) if now == placement => {
                self.outbox.write(&Raw::of(database.write()), event, true).await
            }
            // Khách vừa đổi chỗ hay vừa mất dữ liệu: lượt sau xét lại từ đầu.
            _ => Err(Deferred::by(MOVING_WAIT).into()),
        }
    }
}
