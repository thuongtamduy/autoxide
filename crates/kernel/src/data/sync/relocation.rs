//! The change feed across a split / merge of tenants.
//!
//! Relocation copies the `<module>_changes` rows of the records that move WITH THEIR IDS (verification and cleaning
//! match rows by primary key). The cursor of a device is a change ID (UUIDv7, rising with time), so a device that
//! already holds a cursor never reads a row whose ID is older: after a merge it would never see the records brought
//! into its tenant, after a split it would never get a deletion mark for the records that left. And records nobody
//! changed within the retention period have no change row at all, so no row the kernel could add would cover them.
//!
//! So a split or merge writes a **reset mark** (`record_id` = the run's ID) into the change table of every syncable
//! module, for each tenant whose data changed (the source of a split, and the tenant receiving rows), while that tenant
//! is still frozen: no write that has not committed yet can hold a change ID older than the mark. [`super::SyncLog::changes`] answers
//! `410 sync_cursor_expired` to a cursor older than the newest mark — the device loads the list again, as for a
//! cursor older than the retention period — and a read without a cursor starts after the mark, never handing out a
//! cursor older than it (otherwise a device that just reloaded would be sent back to reload again).

use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Order, Query};
use uuid::Uuid;

use crate::error::Error;
use crate::tenancy::TenantId;

/// `resource` of a reset mark. Resource names are lowercase letters, digits and `_`
/// ([`super::declaration_problems`]), so no module's resource can be called this.
pub(crate) const RESET: &str = "~reset";

/// Writes the reset mark of split / merge run `run` for tenant `tenant` into change table `table`, through
/// `connection` (the caller's transaction) — once: a re-run of the step finds the mark and writes no newer one (a newer
/// mark would send every device that already reloaded back to reload again).
pub(crate) async fn mark_reset<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    tenant: TenantId,
    run: Uuid,
) -> Result<(), Error> {
    let mut existing = Query::select();
    existing
        .column(Alias::new("id"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("resource")).eq(RESET))
        .and_where(Expr::col(Alias::new("record_id")).eq(run))
        .limit(1);
    if connection.query_one(&existing).await?.is_some() {
        return Ok(());
    }
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(table))
        .columns(
            [
                "tenant_id",
                "id",
                "resource",
                "record_id",
                "org_id",
                "owner_id",
                "deleted",
                "changed_at",
            ]
            .map(Alias::new),
        )
        .values([
            tenant.as_uuid().into(),
            Uuid::now_v7().into(),
            RESET.into(),
            run.into(),
            Option::<Uuid>::None.into(),
            Option::<Uuid>::None.into(),
            true.into(),
            Timestamp::now().into(),
        ])
        .map_err(|error| Error::internal(format!("sync reset mark: {error}")))?;
    connection.execute(&insert).await?;
    Ok(())
}

/// The newest reset mark of tenant `tenant` in change table `table` (index `feed_idx`: tenant, resource, id).
pub(crate) async fn last_reset<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    tenant: TenantId,
) -> Result<Option<Uuid>, Error> {
    let mut select = Query::select();
    select
        .column(Alias::new("id"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("resource")).eq(RESET))
        .order_by(Alias::new("id"), Order::Desc)
        .limit(1);
    match connection.query_one(&select).await? {
        Some(row) => Ok(Some(row.try_get("", "id")?)),
        None => Ok(None),
    }
}
