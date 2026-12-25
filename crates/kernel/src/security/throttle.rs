//! Per-key rate limiting, counted in the database: correct when running several servers and when many requests arrive at
//! once, on both SQLite and Postgres.
//!
//! Limits on a public form by client address or by email, one confirmation mail per minute to one address, wrong guesses
//! of a code…
//!
//! - A module creates the table `<module>_throttle` in its migration:
//!   [`helper_tables`](crate::migration::helper_tables) with `HelperTable::Throttle`.
//! - Each key has a counting window. Exceeding the limit within the window blocks the key for the lock time (by default
//!   as long as the window), then counting restarts from zero.
//! - [`Throttle::hit`] counts FIRST and then checks, in one statement: of N requests fired at once at most the limit gets
//!   through.
//! - Per tenant: counts live in the tenant's database under the tenant's id, so one tenant being flooded does not lock
//!   the users of another tenant.
//! - Keys are stored as an HMAC-SHA256 under a key derived from the server's root key (`AUTOXIDE_SECRET_KEY`) for the
//!   tenant: emails, addresses or phone numbers are not stored verbatim, and a copy of the table without the server key
//!   cannot be reversed by trying every IPv4 address or phone number. (A `TenantContext` built by hand, in a test or a
//!   tool, falls back to plain SHA-256.)
//! - The job worker deletes old rows every hour, on every database: no module has to.
//! - A limit per client address builds its key with [`address_key`], never from the raw address.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::time::Duration;

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::error::Error;
use crate::secret::sha256;
use crate::tenancy::TenantContext;

mod purge;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod take;

pub(crate) use purge::purge_all;

/// The longest counting window a [`Throttle`] accepts.
pub(crate) const MAX_WINDOW: Duration = Duration::from_secs(24 * 3600);

/// Purpose of the key that keys stored limiter keys (derived from the root key, per tenant).
const KEY_PURPOSE: &str = "autoxide/throttle/v1";

/// The key of a limit counted per client: `kind` plus one IPv4 address, or the /64 block of an IPv6 address
/// (an IPv4 address written as IPv6, `::ffff:a.b.c.d`, counts as IPv4). One IPv6 client usually owns a whole
/// /64 and can change address on every request, so counting the exact IPv6 address limits nobody; an IPv4
/// address is a real resource, and grouping by /24 would make end users behind a mobile carrier's shared NAT
/// block each other. Same grouping as the HTTP rate limiter. `cargo xtask check` (rule `address-key`)
/// rejects keys built from a raw address.
pub fn address_key(kind: &str, ip: std::net::IpAddr) -> String {
    format!("{kind}:{}", crate::ip_hash::client(ip))
}

/// What a [`Throttle`] says about one hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a hit over the limit is `Ok(Outcome::Limited)`, not an error: refuse the request"]
pub enum Outcome {
    /// Within the limit.
    Allowed,
    /// Blocked.
    Limited {
        /// Seconds until the key is allowed again (rounded up, at least 1): the value for `Error::with_retry_after`.
        retry_after: u64,
    },
}

impl Outcome {
    /// Whether the hit is within the limit.
    pub fn is_allowed(self) -> bool {
        self == Outcome::Allowed
    }
}

/// A limit counted per key in the module's table `<module>_throttle`. Cheap to clone; build it once in `Module::start`.
///
/// It writes on a connection of its own: call it BEFORE opening a write transaction, never inside one (SQLite has one
/// writer, so the call would wait for the transaction that waits for it).
///
/// ```
/// use std::time::Duration;
///
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::http::ClientInfo;
/// use autoxide_kernel::tenancy::TenantContext;
/// use autoxide_kernel::throttle::{Outcome, Throttle, address_key};
///
/// // In `Module::start`: 20 per hour for each client address.
/// fn per_address() -> Result<Throttle, Error> {
///     Throttle::new("forms", 20, Duration::from_secs(3600))
/// }
///
/// async fn refuse_floods(
///     throttle: &Throttle,
///     tenant: &TenantContext,
///     client: &ClientInfo,
/// ) -> Result<(), Error> {
///     let Some(ip) = client.ip else { return Ok(()) };
///     match throttle.hit(tenant, &address_key("lookup", ip)).await? {
///         Outcome::Allowed => Ok(()),
///         Outcome::Limited { retry_after } => Err(Error::too_many_requests(
///             "forms.rate_limited",
///             "Too many requests. Wait {seconds} seconds, then try again.",
///         )
///         .with_param("seconds", retry_after)
///         .with_retry_after(retry_after)),
///     }
/// }
/// ```
#[derive(Clone)]
pub struct Throttle {
    table: String,
    limit: i32,
    window: SignedDuration,
    lock: SignedDuration,
}

impl std::fmt::Debug for Throttle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Throttle")
            .field("table", &self.table)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl Throttle {
    /// Allows `limit` hits per `window` for each key, on the table `<module>_throttle` (`module`: the name of the
    /// calling module). `0` refuses every hit. An error when `window` is zero (it would never limit) or longer than one
    /// day (the kernel deletes older rows).
    pub fn new(module: &str, limit: u32, window: Duration) -> Result<Self, Error> {
        if window > MAX_WINDOW {
            return Err(Error::internal(format!(
                "a throttle window is at most one day (the kernel purges older rows); got {window:?}"
            )));
        }
        let window = positive(window, "window")?;
        let limit = <i32 as TryFrom<u32>>::try_from(limit).map_err(Error::internal)?;
        Ok(Throttle { table: table_name(module), limit, window, lock: window })
    }

    /// Once the limit is exceeded, blocks the key for `lock` instead of the length of the window. An error when `lock`
    /// is zero.
    pub fn with_lock(mut self, lock: Duration) -> Result<Self, Error> {
        self.lock = positive(lock, "lock")?;
        Ok(self)
    }

    /// Whether key `key` of tenant `tenant` is currently blocked, WITHOUT counting.
    #[autoxide_macros::unstable_pub]
    pub async fn check(&self, tenant: &TenantContext, key: &str) -> Result<Outcome, Error> {
        let now = Timestamp::now();
        let select = Query::select()
            .column(Alias::new("locked_until"))
            .from(Alias::new(&self.table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("key")).eq(stored_key(tenant, key).await?))
            .to_owned();
        let row = tenant.database().write().query_one(&select).await?;
        let until = match row {
            Some(row) => row.try_get::<Option<Timestamp>>("", "locked_until")?,
            None => None,
        };
        Ok(match until {
            Some(until) if until > now => Outcome::Limited { retry_after: seconds_up(until - now) },
            _ => Outcome::Allowed,
        })
    }

    /// Counts once for `key` and then evaluates: if blocked (from before or because this hit exceeded the
    /// limit) it returns [`Outcome::Limited`]. A hit that is already blocked is not counted further.
    ///
    /// Concurrent hits each receive a different count, so exactly `limit` hits per window are allowed. To limit only
    /// the wrong attempts (a code, a password), hit before checking the attempt and [`refund`](Self::refund) a right one.
    pub async fn hit(&self, tenant: &TenantContext, key: &str) -> Result<Outcome, Error> {
        // Hai câu cho một lượt được phép: đọc xem có đang bị chặn không (không khoá dòng, lượt bị chặn dừng ở đây), rồi
        // một câu "thêm hay cộng" trả về số đếm của chính lượt này.
        let before = self.check(tenant, key).await?;
        if !before.is_allowed() {
            return Ok(before);
        }
        let hashed = stored_key(tenant, key).await?;
        let now = Timestamp::now();
        let counted = self.count(tenant, &hashed, now).await?;
        // Một lượt đồng thời khác vừa khoá (và đặt lại số đếm về 0) sau khi lượt này qua bước
        // `check`: số đếm trả về lại nhỏ, nhưng khoá đang có hiệu lực — vẫn phải chặn.
        if let Some(until) = counted.locked_until.filter(|until| *until > now) {
            return Ok(Outcome::Limited { retry_after: seconds_up(until - now) });
        }
        if counted.count > i64::from(self.limit) {
            self.lock_if_exceeded(tenant, &hashed, now).await?;
            return Ok(Outcome::Limited { retry_after: seconds_up(self.lock) });
        }
        Ok(Outcome::Allowed)
    }

    /// Counts once for `key` without evaluating (e.g. recording one failed login).
    #[autoxide_macros::unstable_pub]
    pub async fn record(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        let hashed = stored_key(tenant, key).await?;
        let now = Timestamp::now();
        if self.count(tenant, &hashed, now).await?.count > i64::from(self.limit) {
            self.lock_if_exceeded(tenant, &hashed, now).await?;
        }
        Ok(())
    }

    /// Adds one to the count of the hashed key `hashed` with ONE statement and returns the count after
    /// adding: with no row yet it inserts with 1; when the old window has ended it starts a new window with 1.
    /// `INSERT … ON CONFLICT DO UPDATE … RETURNING` runs on both SQLite (from 3.35) and Postgres; the
    /// database queues concurrent hits on that row. Also returns the row's `locked_until` (the add statement
    /// does not change this column).
    async fn count(
        &self,
        tenant: &TenantContext,
        hashed: &str,
        now: Timestamp,
    ) -> Result<Counted, Error> {
        let table = Alias::new(&self.table);
        // Cột của dòng đang có, ghi kèm tên bảng cho rõ (không lẫn với `excluded`).
        let column = |name: &str| Expr::col((table.clone(), Alias::new(name)));
        let fresh = column("window_started_at").gt(now - self.window);
        let upsert = Query::insert()
            .into_table(table.clone())
            .columns(["tenant_id", "key", "count", "window_started_at"].map(Alias::new))
            .values_panic([tenant.id().as_uuid().into(), hashed.into(), 1.into(), now.into()])
            .on_conflict(
                OnConflict::columns([Alias::new("tenant_id"), Alias::new("key")])
                    .value(
                        Alias::new("count"),
                        Expr::case(fresh.clone(), column("count").add(1)).finally(1),
                    )
                    .value(
                        Alias::new("window_started_at"),
                        Expr::case(fresh, column("window_started_at")).finally(now),
                    )
                    .to_owned(),
            )
            .returning(Query::returning().columns(["count", "locked_until"].map(Alias::new)))
            .to_owned();
        let row = tenant.database().write().query_one(&upsert).await?.ok_or_else(|| {
            Error::internal(format!("counting in `{}` returned no row", self.table))
        })?;
        Ok(Counted {
            count: i64::from(row.try_get::<i32>("", "count")?),
            locked_until: row.try_get::<Option<Timestamp>>("", "locked_until")?,
        })
    }

    /// Gives back one counted hit (e.g. the attempt turned out not to be wrong): a real user is not penalized unfairly.
    pub async fn refund(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        let update = Query::update()
            .table(Alias::new(&self.table))
            .value(Alias::new("count"), Expr::col(Alias::new("count")).sub(1))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("key")).eq(stored_key(tenant, key).await?))
            .and_where(Expr::col(Alias::new("count")).gt(0))
            .to_owned();
        tenant.database().write().execute(&update).await?;
        Ok(())
    }

    /// Forgets every counted hit of `key` (e.g. a correct login).
    pub async fn clear(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        let delete = Query::delete()
            .from_table(Alias::new(&self.table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("key")).eq(stored_key(tenant, key).await?))
            .to_owned();
        tenant.database().write().execute(&delete).await?;
        Ok(())
    }

    /// When the threshold is exceeded, blocks until `now + lock` and restarts counting from zero, so once
    /// unblocked the full number of attempts is available again as new.
    async fn lock_if_exceeded(
        &self,
        tenant: &TenantContext,
        hashed: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let update = Query::update()
            .table(Alias::new(&self.table))
            .value(Alias::new("locked_until"), Some(now + self.lock))
            .value(Alias::new("count"), 0)
            .value(Alias::new("window_started_at"), now)
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("key")).eq(hashed))
            // Lượt vượt mức mới chặn: `limit` lượt đầu vẫn được.
            .and_where(Expr::col(Alias::new("count")).gt(self.limit))
            .to_owned();
        let locked = tenant.database().write().execute(&update).await?.rows_affected();
        if locked > 0 {
            metrics::counter!("kernel_throttle_locks_total", "table" => self.table.clone())
                .increment(1);
        }
        Ok(())
    }
}

/// Result of the "insert or add" statement: this hit's own count and the row's lock expiry (if any).
struct Counted {
    count: i64,
    locked_until: Option<Timestamp>,
}

/// `duration`, refused when zero: `what` of zero length would switch the limit off without a word.
fn positive(duration: Duration, what: &str) -> Result<SignedDuration, Error> {
    if duration.is_zero() {
        return Err(Error::internal(format!("a throttle {what} must be longer than zero")));
    }
    SignedDuration::try_from(duration).map_err(Error::internal)
}

/// Number of seconds (rounded up, at least 1) of `duration`.
fn seconds_up(duration: SignedDuration) -> u64 {
    let millis = Ord::max(i64::try_from(duration.as_millis()).unwrap_or(i64::MAX), 0);
    Ord::max(<u64 as TryFrom<i64>>::try_from((millis + 999) / 1000).unwrap_or(1), 1)
}

fn table_name(module: &str) -> String {
    format!("{module}_throttle")
}

/// The stored form of the counted key `key`: HMAC-SHA256 under the key derived from the server's root key for
/// `tenant` (base64url, 43 characters); plain SHA-256 for a context built by hand (see the top of the file). Rows
/// stored before keys were keyed simply stop matching: those counters start again from zero.
async fn stored_key(tenant: &TenantContext, key: &str) -> Result<String, Error> {
    let Some(secret) = tenant.secret() else { return Ok(sha256(key)) };
    let derived = secret.derive_for(tenant.id(), KEY_PURPOSE).await?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&derived)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(key.as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// Adds the steps that create the table `<module>_throttle` to `plan` (`HelperTable::Throttle`).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = table_name(module);
    plan.create_table(
        Table::new(&table)
            .column(schema::uuid("tenant_id"))
            // HMAC-SHA256 (base64url) của khoá đếm.
            .column(schema::string_len("key", 64))
            .column(schema::integer("count"))
            .column(schema::timestamp_with_time_zone("window_started_at"))
            .column(schema::timestamp_with_time_zone_null("locked_until"))
            .primary_key(["tenant_id", "key"]),
    );
    // Job dọn quét mọi khách theo cửa sổ đếm.
    plan.create_index(
        Index::new(format!("{table}_window_sweep_idx")).on(&table, ["window_started_at"]),
    );
}

/// Adds the step that drops the table `<module>_throttle` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(table_name(module));
}

#[cfg(test)]
mod tests {
    use super::address_key;

    #[test]
    fn khoa_theo_khoi_dia_chi() {
        let ip = |text: &str| text.parse().unwrap();
        // Xoay địa chỉ trong một /64 (IPv6): vẫn một khoá.
        assert_eq!(
            address_key("otp-ip", ip("2001:db8:1:2::1")),
            address_key("otp-ip", ip("2001:db8:1:2::30"))
        );
        assert_ne!(
            address_key("otp-ip", ip("2001:db8:1:2::1")),
            address_key("otp-ip", ip("2001:db8:1:3::1"))
        );
        // IPv4: từng địa chỉ — khách sau NAT của nhà mạng chung một /24 không chặn nhau.
        assert_ne!(
            address_key("otp-ip", ip("203.0.113.7")),
            address_key("otp-ip", ip("203.0.113.200"))
        );
        assert_eq!(address_key("otp-ip", ip("::ffff:203.0.113.7")), "otp-ip:203.0.113.7");
    }
}
