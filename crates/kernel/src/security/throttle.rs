//! Per-key rate limiting, counted in the database: correct when running several servers and when
//! many requests arrive at once, on both SQLite and Postgres.
//!
//! Used for: login locks by email (`auth`), form submission limits by hashed IP or by email
//! (anti-spam), limits on confirmation emails sent to one address…
//!
//! - A module adds `throttle_migration("m00xx_create_throttle", "<module>")` to its own
//!   migrations (table `<module>_throttle`), like `jobs_migration`.
//! - Each key has a counting window of length `window`. Exceeding `limit` hits within the window blocks the key
//!   for `lock` (default equal to `window`), then counting restarts from zero.
//! - Counted keys are stored as an HMAC-SHA256 under a key derived from the server's root key
//!   (`AUTOXIDE_SECRET_KEY`) for the tenant: emails, IPs or phone numbers are not stored verbatim, and a copy of the
//!   table without the server key cannot be reversed by trying every IPv4 address or phone number. A context built by
//!   hand (tests, tools — not from the database registry) falls back to plain SHA-256.
//! - Windows are at most one day ([`MAX_WINDOW`]): the job worker's hourly clean-up deletes, in
//!   every `<module>_throttle` table of every database, the rows whose window started more than 25 hours ago and
//!   that are not blocked — no module has to remember to purge. A module may still call [`Throttle::purge`] in its
//!   own clean-up to keep rows for a shorter time.
//! - Each count is ONE "insert or add" statement that returns the count — the database queues
//!   concurrent requests itself, and no request overwrites another request's count. [`Throttle::hit`] counts
//!   FIRST and then checks, so N requests fired at once cannot exceed `limit`.
//! - Per tenant (step 33): every function takes the tenant; counts live in the tenant's database, primary key
//!   `(tenant_id, key)` — one tenant being flooded does not lock the users of another tenant.
//! - A limit counted per client address builds its key with [`address_key`] (one IPv4 address, or one IPv6 /64)
//!   — never from the raw address: a client behind IPv6 owns a whole /64 and can change address on every
//!   request.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::time::Duration;

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, OnConflict, Query};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::database::Database;
use crate::error::Error;
use crate::secret::sha256;
use crate::tenancy::TenantContext;

mod sms_codes;

pub(crate) use sms_codes::SmsCodeLimits;
pub use sms_codes::{SmsCodeBudget, SmsCodeUse};

/// The longest counting window a [`Throttle`] accepts.
pub(crate) const MAX_WINDOW: Duration = Duration::from_secs(24 * 3600);

/// Rows are kept this long after their window started (when not blocked): longer than [`MAX_WINDOW`].
const KEEP_AFTER_WINDOW: Duration = Duration::from_secs(25 * 3600);

/// Purpose of the key that keys stored limiter keys (derived from the root key, per tenant).
const KEY_PURPOSE: &str = "autoxide/throttle/v1";

/// The key of a limit counted per client: `kind` plus one IPv4 address, or the /64 block of an IPv6 address
/// (an IPv4 address written as IPv6, `::ffff:a.b.c.d`, counts as IPv4). One IPv6 client usually owns a whole
/// /64 and can change address on every request, so counting the exact IPv6 address limits nobody; an IPv4
/// address is a real resource, and grouping by /24 would make customers behind a mobile carrier's shared NAT
/// block each other. Same grouping as the HTTP rate limiter. `cargo xtask check` (rule `address-key`)
/// rejects keys built from a raw address.
pub fn address_key(kind: &str, ip: std::net::IpAddr) -> String {
    format!("{kind}:{}", crate::ip_hash::client(ip))
}

/// The key of a limit counted per network, looser than [`address_key`]: `kind` plus the /48 block of an IPv6
/// address or the /24 block of an IPv4 address ([`crate::ip_hash::network`]). A client that rotates through the
/// many /64 blocks of its /48 gets past a per-/64 limit; this second limit still counts it as one.
pub(crate) fn network_key(kind: &str, ip: std::net::IpAddr) -> String {
    format!("{kind}:{}", crate::ip_hash::network(ip))
}

/// Result of one evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Allowed,
    /// Blocked; retry after this many seconds (rounded up).
    Limited {
        retry_after: u64,
    },
}

impl Outcome {
    pub fn is_allowed(self) -> bool {
        self == Outcome::Allowed
    }
}

/// A counter on the table `<module>_throttle`.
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
    /// Allows `limit` hits per `window` (at most [`MAX_WINDOW`]) on the table `<module>_throttle`.
    pub fn new(module: &str, limit: u32, window: Duration) -> Result<Self, Error> {
        if window > MAX_WINDOW {
            return Err(Error::internal(format!(
                "a throttle window is at most one day (the kernel purges older rows); got {window:?}"
            )));
        }
        let limit = <i32 as TryFrom<u32>>::try_from(limit).map_err(Error::internal)?;
        let window = SignedDuration::try_from(window).map_err(Error::internal)?;
        Ok(Throttle { table: table_name(module), limit, window, lock: window })
    }

    /// The module that owns the table (`<module>_throttle`) — so anti-spam reads the nonce table of the same module.
    pub(crate) fn owner(&self) -> Option<&str> {
        self.table.strip_suffix("_throttle")
    }

    /// When the limit is exceeded, blocks for `lock` (instead of `window`).
    pub fn with_lock(mut self, lock: Duration) -> Result<Self, Error> {
        self.lock = SignedDuration::try_from(lock).map_err(Error::internal)?;
        Ok(self)
    }

    /// Whether key `key` of tenant `tenant` is currently blocked, WITHOUT counting.
    pub async fn check(&self, tenant: &TenantContext, key: &str) -> Result<Outcome, Error> {
        let now = now();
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
    /// Two statements for an allowed hit: read whether it is blocked (no row lock — a blocked hit
    /// stops here), then one "insert or add" statement that returns the count of THIS very hit. Concurrent hits
    /// each receive a different count, so exactly `limit` hits are allowed.
    pub async fn hit(&self, tenant: &TenantContext, key: &str) -> Result<Outcome, Error> {
        let before = self.check(tenant, key).await?;
        if !before.is_allowed() {
            return Ok(before);
        }
        let hashed = stored_key(tenant, key).await?;
        let now = now();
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
    pub async fn record(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        let hashed = stored_key(tenant, key).await?;
        let now = now();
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

    /// Takes up to `n` hits of key `key` in the current window with ONE statement: used for batched
    /// rate limiting — each server takes a batch and spends it gradually in memory, asking again only when it
    /// is used up. The count adds `n` directly (exceeding `limit` is fine: later hits in the window get 0),
    /// so the number of hits granted can be computed from the returned count: `min(n, limit − (count − n))`.
    /// Concurrent hits are queued by the database on the row, so the total granted in one window does not
    /// exceed `limit`. It does not touch `locked_until` (that belongs to [`hit`](Self::hit)).
    pub async fn take(&self, tenant: &TenantContext, key: &str, n: u32) -> Result<Taken, Error> {
        let wanted = <i32 as TryFrom<u32>>::try_from(n).map_err(Error::internal)?;
        let now = now();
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

    /// Deletes, through `target`, the rows (all tenants) whose window started before `before` and that are no longer
    /// blocked, in batches of a thousand rows, at most ten batches per call (a backlog goes over several runs). The
    /// kernel already does this every hour for rows older than 25 hours; a module calls it in its own clean-up only
    /// to keep rows for a shorter time. `target` is a write handle of `db` across every tenant: the write
    /// transaction of `job.sweep_all_tenants(&REASON)?.begin_write()`, committed afterwards. Returns the number of
    /// rows deleted.
    pub async fn purge<T: PurgeTarget + ?Sized>(
        &self,
        target: &T,
        before: Timestamp,
    ) -> Result<u64, Error> {
        let connection = &crate::db::Via::from_connection(target.purge_connection());
        let now = now();
        let table = Alias::new(&self.table);
        let mut deleted = 0;
        for _ in 0..PURGE_ROUNDS {
            // tenant-scope: dọn theo hạn mọi khách, không đọc dữ liệu nào ra.
            // Khoá chính là (tenant_id, key): xoá theo lô bằng cặp cột (`(a, b) IN (SELECT a, b … LIMIT n)`), cú pháp
            // chung của Postgres và SQLite (≥ 3.15).
            let batch = Query::select()
                .columns([Alias::new("tenant_id"), Alias::new("key")])
                .from(table.clone())
                .cond_where(expired(before, now))
                .limit(PURGE_BATCH)
                .to_owned();
            let delete = Query::delete()
                .from_table(table.clone())
                .and_where(
                    Expr::tuple([Expr::col(Alias::new("tenant_id")), Expr::col(Alias::new("key"))])
                        .in_subquery(batch),
                )
                .to_owned();
            let count = connection.execute(&delete).await?.rows_affected();
            deleted += count;
            if count < PURGE_BATCH {
                break;
            }
        }
        Ok(deleted)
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

/// Rows a window older than `before` and no longer blocked at `now`.
fn expired(before: Timestamp, now: Timestamp) -> Condition {
    Condition::all().add(Expr::col(Alias::new("window_started_at")).lt(before)).add(
        Condition::any()
            .add(Expr::col(Alias::new("locked_until")).is_null())
            .add(Expr::col(Alias::new("locked_until")).lt(now)),
    )
}

/// Rows deleted per statement of [`Throttle::purge`], and statements per call.
const PURGE_BATCH: u64 = 1000;
const PURGE_ROUNDS: usize = 10;

/// Where [`Throttle::purge`] deletes: a handle of `db` ([`Executor`](crate::db::Executor)) — the write transaction
/// of `job.sweep_all_tenants(&REASON)?.begin_write()` — or a raw [`Database`], the old path that goes before 1.0.
/// Sealed: only these.
pub trait PurgeTarget: purge_target::Sealed + Sync {
    #[doc(hidden)]
    fn purge_connection(&self) -> crate::db::Connection<'_>;
}

mod purge_target {
    pub trait Sealed {}
}

impl<C: crate::db::Executor + ?Sized> purge_target::Sealed for C {}

impl<C: crate::db::Executor + ?Sized> PurgeTarget for C {
    fn purge_connection(&self) -> crate::db::Connection<'_> {
        self.executor()
    }
}

// Đường cũ (module chưa chuyển sang `sweep_all_tenants`, vd `auth`): xoá thẳng trên kết nối ghi, mỗi lô tự commit. Gỡ
// ở G20 C cùng `JobContext.database` công khai.
impl purge_target::Sealed for Database {}

impl PurgeTarget for Database {
    fn purge_connection(&self) -> crate::db::Connection<'_> {
        crate::db::Connection::legacy(self.write())
    }
}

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

/// Result of the "insert or add" statement: this hit's own count and the row's lock expiry (if any).
struct Counted {
    count: i64,
    locked_until: Option<Timestamp>,
}

/// Number of seconds (rounded up, at least 1) of `duration`.
fn seconds_up(duration: SignedDuration) -> u64 {
    let millis = Ord::max(i64::try_from(duration.as_millis()).unwrap_or(i64::MAX), 0);
    Ord::max(<u64 as TryFrom<i64>>::try_from((millis + 999) / 1000).unwrap_or(1), 1)
}

fn now() -> Timestamp {
    Timestamp::now()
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

/// Purges every limiter table (`<module>_throttle`, found in the database's catalog — every module that uses
/// [`Throttle`], enabled or turned off) of `database`: rows whose window started more than 25 hours ago and that are
/// not blocked. The job worker calls it in its hourly clean-up of every database. Returns the number of rows deleted.
pub(crate) async fn purge_all(database: &Database) -> Result<u64, Error> {
    let before = now() - SignedDuration::try_from(KEEP_AFTER_WINDOW).map_err(Error::internal)?;
    let mut deleted = 0;
    for table in throttle_tables(database).await? {
        let throttle =
            Throttle { table, limit: 1, window: SignedDuration::ZERO, lock: SignedDuration::ZERO };
        // Một bảng lạ (module ngoài repo, khác cột) không chặn việc dọn các bảng khác. Kết nối ghi thô của kernel
        // (không transaction): mỗi lô tự commit, không giữ khoá ghi suốt cả lượt dọn.
        // tenant-scope: dọn theo hạn mọi khách của database, không đọc dữ liệu nào ra.
        match throttle.purge(&crate::db::Raw::of(database.write()), before).await {
            Ok(count) => deleted += count,
            Err(error) => {
                tracing::warn!(table = %throttle.table, error = %error, "purging a limiter table failed")
            }
        }
    }
    Ok(deleted)
}

/// The limiter tables of `database`: names ending in `_throttle`, made only of lowercase letters, digits and `_`
/// (module names). Reads only the catalog (`information_schema` / `sqlite_master`).
async fn throttle_tables(database: &Database) -> Result<Vec<String>, Error> {
    use sea_orm::DbBackend;
    let read = database.read();
    let mut query = Query::select();
    match read.get_database_backend() {
        DbBackend::Postgres => {
            query
                // `::text`: `table_name` is an `information_schema` identifier type, not read as a string.
                .expr_as(Expr::cust("table_name::text"), Alias::new("name"))
                .from((Alias::new("information_schema"), Alias::new("tables")))
                .and_where(Expr::col(Alias::new("table_schema")).eq(Expr::cust("CURRENT_SCHEMA()")))
                .and_where(Expr::col(Alias::new("table_type")).eq("BASE TABLE"));
        }
        DbBackend::Sqlite => {
            query
                .column(Alias::new("name"))
                .from(Alias::new("sqlite_master"))
                .and_where(Expr::col(Alias::new("type")).eq("table"));
        }
        other => {
            return Err(Error::internal(format!(
                "listing limiter tables is not supported on {}",
                other.as_str()
            )));
        }
    }
    let mut tables = Vec::new();
    for row in read.query_all(&query).await? {
        let name: String = row.try_get("", "name")?;
        let module = name.strip_suffix("_throttle").unwrap_or_default();
        let plain = module
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if !module.is_empty() && plain {
            tables.push(name);
        }
    }
    tables.sort();
    Ok(tables)
}

/// Migration that creates the table `<module>_throttle`. A module that uses [`Throttle`] adds it to its list of
/// migrations.
pub fn throttle_migration(
    name: &'static str,
    module: &'static str,
) -> Box<dyn crate::migration::Migration> {
    Box::new(ThrottleMigration { name, module })
}

struct ThrottleMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for ThrottleMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = table_name(self.module);
        plan.create_table(
            Table::new(&table)
                // SHA-256 (base64url) của khoá đếm.
                .column(schema::string_len("key", 64).primary_key())
                .column(schema::integer("count"))
                .column(schema::timestamp_with_time_zone("window_started_at"))
                .column(schema::timestamp_with_time_zone_null("locked_until")),
        );
        plan.create_index(
            Index::new(format!("{table}_window_idx")).on(&table, ["window_started_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(table_name(self.module));
    }
}

/// The table `<module>_throttle` after upgrading per tenant (step 33 A4): primary key `(tenant_id, key)`;
/// cleanup index (all tenants) `…_window_sweep_idx`. Added to the module's migration like
/// [`event::tenant_table`](crate::event::tenant_table).
pub fn tenant_table(module: &str) -> crate::tenancy::migration::TenantTable {
    let table = table_name(module);
    crate::tenancy::migration::TenantTable::new(&table)
        .primary_key(["tenant_id", "key"])
        .sweep_index(format!("{table}_window_sweep_idx"), ["window_started_at"])
        .drop_index(format!("{table}_window_idx"))
}

#[cfg(test)]
mod tests {
    use super::{address_key, network_key};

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

    #[test]
    fn khoa_theo_mang_rong_hon() {
        let ip = |text: &str| text.parse().unwrap();
        // Hai /64 khác nhau trong cùng một /48: một khoá mạng.
        assert_eq!(
            network_key("sms-net", ip("2001:db8:1:2::1")),
            network_key("sms-net", ip("2001:db8:1:ff::9"))
        );
        assert_eq!(network_key("sms-net", ip("2001:db8:1:2::1")), "sms-net:2001:db8:1::");
        assert_ne!(
            network_key("sms-net", ip("2001:db8:1::1")),
            network_key("sms-net", ip("2001:db8:2::1"))
        );
        // IPv4: theo /24.
        assert_eq!(
            network_key("sms-net", ip("203.0.113.7")),
            network_key("sms-net", ip("::ffff:203.0.113.200"))
        );
        assert_eq!(network_key("sms-net", ip("203.0.113.7")), "sms-net:203.0.113.0");
    }
}
