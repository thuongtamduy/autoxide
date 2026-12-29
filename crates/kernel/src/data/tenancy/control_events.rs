//! Events of a tenant about a row of its own in the register (`kernel_tenants`, `kernel_tenant_domains`), recorded in the
//! transaction that changes the row: the change and its event exist together or not at all. The event belongs to the
//! tenant (its audit log, its webhooks). An event for a tenant whose data is gone (deleted, abandoned) is dropped.

use super::admin::TenantRow;
use super::{TenantId, TenantStatus};
use crate::db::{Access, Queries as _, Raw, Tx};
use crate::error::Error;
use crate::event::{Actor, Event, Outbox};

/// Records events of tenants from transactions of the register. Cheap to clone.
#[derive(Clone)]
pub(crate) struct ControlEvents {
    outbox: Outbox,
}

impl ControlEvents {
    pub(crate) fn new(outbox: Outbox) -> Self {
        ControlEvents { outbox }
    }

    /// Records `event` of tenant `tenant`, caused by `actor`, about `subject`, in `transaction`: the one that makes the
    /// change.
    pub(crate) async fn record<A: Access, E: Event>(
        &self,
        transaction: &Tx<A>,
        tenant: TenantId,
        actor: Actor,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let event = self.outbox.prepare(tenant, actor, Some(subject), event, None)?;
        let row = transaction
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(tenant.as_uuid()))
            .one()
            .await?;
        // Dòng của khách đã mất dữ liệu không đổi được nữa (API từ chối), nên không có gì để ghi.
        if row
            .is_none_or(|row| TenantStatus::parse(&row.status).is_some_and(TenantStatus::is_final))
        {
            return Ok(());
        }
        self.outbox.write(&Raw::of(&transaction.transaction), event, false).await
    }
}
