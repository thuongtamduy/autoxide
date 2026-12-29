//! The tenant lease: at most one process provisions or reseeds a tenant, erases it, or deletes a copy of its data, at a
//! time; a move waits until no one holds it. Kept on the tenant's row of `kernel_tenants`: `lease_holder` (the id of one
//! such run) and `lease_until` (milliseconds since the Unix epoch, by the clock of the control database).
//!
//! Every time is taken and compared by the database inside the statement that writes or checks the lease, never by
//! the clock of an application server: two servers whose clocks disagree still agree on who holds a tenant.

use std::time::Duration;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait, DbBackend};
use uuid::Uuid;

use super::TenantStatus;
use crate::error::Error;

/// How long a lease lasts after it is taken or renewed: longer than several renewals, so a live holder never loses
/// it; a holder that stopped (crashed, cut off) leaves it to expire.
pub(crate) const LEASE: Duration = Duration::from_secs(600);

/// For work that does not depend on the status of the tenant (deleting a copy it does not use).
pub(crate) const ANY_STATUS: [&str; 8] = [
    TenantStatus::Provisioning.as_str(),
    TenantStatus::Active.as_str(),
    TenantStatus::Suspended.as_str(),
    TenantStatus::Maintenance.as_str(),
    TenantStatus::Moving.as_str(),
    TenantStatus::Deleted.as_str(),
    TenantStatus::Merged.as_str(),
    TenantStatus::Abandoned.as_str(),
];

const TABLE: &str = "kernel_tenants";
const HOLDER: &str = "lease_holder";
const UNTIL: &str = "lease_until";

/// The current time of a database, in milliseconds since the Unix epoch, as an SQL expression evaluated by the
/// database itself. The two databases spell it differently; nothing else in the lease differs.
//
// Trait (thay vì `match` rải rác): chỗ duy nhất rẽ nhánh theo database, test trên cả hai (`admin/provision_tests.rs`).
pub(crate) trait DatabaseClock {
    fn now_millis(&self) -> Result<Expr, Error>;
}

impl DatabaseClock for DbBackend {
    fn now_millis(&self) -> Result<Expr, Error> {
        Ok(Expr::cust(match self {
            // `clock_timestamp()`: giờ lúc chạy câu lệnh (`now()` của SQL là giờ bắt đầu transaction — transaction chờ lock lâu
            // thì lệch).
            DbBackend::Postgres => "CAST(EXTRACT(EPOCH FROM clock_timestamp()) * 1000 AS BIGINT)",
            // `julianday('now')`: số ngày (có phần lẻ, tới mili giây) kể từ mốc Julian; 2440587.5 là ngày 1970-01-01.
            DbBackend::Sqlite => "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)",
            other => return Err(Error::internal(format!("unsupported database {other:?}"))),
        }))
    }
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// The condition "no one holds the lease of the row": never taken, released, or expired by the database's clock.
pub(crate) fn free(backend: DbBackend) -> Result<Expr, Error> {
    Ok(Expr::col(Alias::new(HOLDER))
        .is_null()
        .or(Expr::col(Alias::new(UNTIL)).is_null())
        .or(Expr::col(Alias::new(UNTIL)).lt(backend.now_millis()?)))
}

/// The condition "the lease of the row is held by `holder`" (expired or not: a holder whose lease expired while no
/// one else took it may go on).
pub(crate) fn held_by(holder: Uuid) -> Expr {
    Expr::col(Alias::new(HOLDER)).eq(holder)
}

fn statuses(statuses: &[&str]) -> Expr {
    Expr::col(Alias::new("status")).is_in(statuses.iter().map(|status| (*status).to_owned()))
}

/// Takes the lease of tenant `tenant` for `holder` when no one holds it and its status is one of `when`. `false`:
/// someone else holds it, or the status is not one of `when` (the caller reads the tenant to tell which).
pub(crate) async fn take(
    connection: &impl ConnectionTrait,
    tenant: Uuid,
    holder: Uuid,
    when: &[&str],
) -> Result<bool, Error> {
    let backend = connection.get_database_backend();
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new(HOLDER), holder)
        .value(Alias::new(UNTIL), backend.now_millis()?.add(millis(LEASE)))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .and_where(statuses(when))
        .cond_where(Condition::all().add(free(backend)?))
        .to_owned();
    Ok(connection.execute(&update).await?.rows_affected() > 0)
}

/// Extends the lease `holder` holds on tenant `tenant` while its status is one of `when`. `false`: the lease went to
/// someone else (it expired and was taken), or the status is not one of `when`.
pub(crate) async fn renew(
    connection: &impl ConnectionTrait,
    tenant: Uuid,
    holder: Uuid,
    when: &[&str],
) -> Result<bool, Error> {
    let backend = connection.get_database_backend();
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new(UNTIL), backend.now_millis()?.add(millis(LEASE)))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .and_where(held_by(holder))
        .and_where(statuses(when))
        .to_owned();
    Ok(connection.execute(&update).await?.rows_affected() > 0)
}

/// Gives back the lease `holder` holds on tenant `tenant` (nothing when it is no longer theirs).
pub(crate) async fn release(
    connection: &impl ConnectionTrait,
    tenant: Uuid,
    holder: Uuid,
) -> Result<(), Error> {
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new(HOLDER), Option::<Uuid>::None)
        .value(Alias::new(UNTIL), Option::<i64>::None)
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .and_where(held_by(holder))
        .to_owned();
    connection.execute(&update).await?;
    Ok(())
}

/// Ends a lease of tenant `tenant` that lapsed: its holder, should it wake up, cannot renew it any more. `false`: someone
/// holds the tenant now.
pub(crate) async fn end_lapsed(
    connection: &impl ConnectionTrait,
    tenant: Uuid,
) -> Result<bool, Error> {
    let backend = connection.get_database_backend();
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new(HOLDER), Option::<Uuid>::None)
        .value(Alias::new(UNTIL), Option::<i64>::None)
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .cond_where(Condition::all().add(free(backend)?))
        .to_owned();
    Ok(connection.execute(&update).await?.rows_affected() > 0)
}

/// Whether someone holds the lease of tenant `tenant` now (by the database's clock).
pub(crate) async fn is_held(
    connection: &impl ConnectionTrait,
    tenant: Uuid,
) -> Result<bool, Error> {
    let backend = connection.get_database_backend();
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .and_where(free(backend)?.not())
        .to_owned();
    Ok(connection.query_one(&select).await?.is_some())
}
