//! Taking a batch of hits at once ([`Throttle::take`]): the shared rate limiters of the kernel, and modules that send a
//! fixed number of messages per window.

use std::time::Duration;

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};

use super::{Throttle, stored_key};
use crate::error::Error;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// Result of [`Throttle::take`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Taken {
    /// Number of hits granted, from 0 up to the number requested.
    pub granted: u32,
    /// Time left in the window: granted hits can only be used within this span; when 0 is granted, retry after
    /// this long.
    pub window_left: Duration,
}

impl Throttle {
    /// Takes up to `n` hits of key `key` in the current window with ONE statement: used for batched
    /// rate limiting — each server takes a batch and spends it gradually in memory, asking again only when it
    /// is used up. The count adds `n` directly (exceeding `limit` is fine: later hits in the window get 0),
    /// so the number of hits granted can be computed from the returned count: `min(n, limit − (count − n))`.
    /// Concurrent hits are queued by the database on the row, so the total granted in one window does not
    /// exceed `limit`. It does not touch `locked_until` (that belongs to [`hit`](Self::hit)).
    #[autoxide_macros::unstable_pub]
    pub async fn take(&self, tenant: &TenantContext, key: &str, n: u32) -> Result<Taken, Error> {
        let wanted = <i32 as TryFrom<u32>>::try_from(n).map_err(Error::internal)?;
        let now = Timestamp::now();
        let table = Alias::new(&self.table);
        let column = |name: &str| Expr::col((table.clone(), Alias::new(name)));
        let fresh = column("window_started_at").gt(now - self.window);
        let upsert = Query::insert()
            .into_table(table.clone())
            .columns(["tenant_id", "key", "count", "window_started_at"].map(Alias::new))
            .values_panic([
                tenant.id().as_uuid().into(),
                stored_key(tenant, key).await?.into(),
                wanted.into(),
                now.into(),
            ])
            .on_conflict(
                OnConflict::columns([Alias::new("tenant_id"), Alias::new("key")])
                    .value(
                        Alias::new("count"),
                        Expr::case(fresh.clone(), column("count").add(wanted)).finally(wanted),
                    )
                    .value(
                        Alias::new("window_started_at"),
                        Expr::case(fresh, column("window_started_at")).finally(now),
                    )
                    .to_owned(),
            )
            .returning(Query::returning().columns(["count", "window_started_at"].map(Alias::new)))
            .to_owned();
        let row = tenant.database().write().query_one(&upsert).await?.ok_or_else(|| {
            Error::internal(format!("taking from `{}` returned no row", self.table))
        })?;
        let count = i64::from(row.try_get::<i32>("", "count")?);
        let started = row.try_get::<Timestamp>("", "window_started_at")?;
        let before = count - i64::from(wanted);
        let granted = (i64::from(self.limit) - before).clamp(0, i64::from(wanted));
        let ends = started + self.window;
        Ok(Taken {
            granted: <u32 as TryFrom<i64>>::try_from(granted).unwrap_or(0),
            window_left: std::time::Duration::try_from(ends - now).unwrap_or_default(),
        })
    }
}
