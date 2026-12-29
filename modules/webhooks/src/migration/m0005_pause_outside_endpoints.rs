//! Version 0.9 let people of a parent tenant work in its child tenants, and set up webhooks of the whole tenant there. They
//! no longer can, but such an endpoint has no owner to check, so it would go on sending the tenant's events to an address
//! chosen by someone who has no right to them any more. It is paused (`creator_outside_tenant`), not deleted: someone of
//! the tenant looks at the address and turns it on again, which makes them its owner.
//!
//! An endpoint made, pointed or turned on last by someone from outside the tenant is one without `owner_id`. Platform staff
//! and support leave the same trace, so theirs in a former child tenant is paused too.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::scope::CREATOR_OUTSIDE_TENANT;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_pause_outside_endpoints"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(PauseOutside);
    }

    // Không bật lại: quyền của người đã dựng endpoint không trở lại cùng bản cũ.
    fn down(&self, _plan: &mut Plan) {}
}

/// The columns this step needs, as they are at this migration.
#[derive(Record, Clone, Debug)]
#[record(table = "webhooks_endpoint", scope = tenant)]
struct Endpoint {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    owner_id: Option<Uuid>,
    disabled_at: Option<Timestamp>,
    paused_reason: Option<String>,
    updated_at: Timestamp,
}

struct PauseOutside;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for PauseOutside {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        for tenant in db.former_child_tenants().await? {
            // Số endpoint của một khách có trần (`endpoint_limit`): đọc một lần.
            let outside = db
                .find::<Endpoint>()
                .filter(Endpoint::TENANT_ID.eq(TenantKey::new(tenant)))
                .filter(Endpoint::OWNER_ID.is_null())
                .filter(Endpoint::DISABLED_AT.is_null())
                .all()
                .await?;
            let paused = outside.into_iter().map(|endpoint| Endpoint {
                disabled_at: Some(now),
                paused_reason: Some(CREATOR_OUTSIDE_TENANT.to_owned()),
                updated_at: now,
                ..endpoint
            });
            let columns = [
                Endpoint::DISABLED_AT.updated(),
                Endpoint::PAUSED_REASON.updated(),
                Endpoint::UPDATED_AT.updated(),
            ];
            let paused = db.update_by_key(paused, columns).await?;
            if paused > 0 {
                tracing::warn!(
                    tenant_id = %tenant,
                    paused,
                    "webhook endpoints set up by someone from outside this former child tenant are paused; review their \
                     addresses, then turn on those the tenant wants"
                );
            }
        }
        Ok(())
    }
}
