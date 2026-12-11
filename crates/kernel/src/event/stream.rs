//! Real-time event stream: pushes to clients over Server-Sent Events the events that
//! modules **explicitly declare** streamable ([`EventInfo::streamable`](super::EventInfo::streamable)), with
//! the same content and permissions as reading the record through REST. NOT "per-table realtime" (pushing
//! every row change): tables are never exposed, only declared events.
//!
//! Reads from the `<module>_events` tables (transactional outbox) - correct with multiple servers: an event
//! written on server A is still received by a client connected to server B. One [`StreamHub`] per process: a
//! single shared polling loop for all connections (N connections do not become N queries per second),
//! querying only the databases of tenants that have listeners, then broadcasting to connections through
//! `tokio::sync::broadcast`.
//!
//! Why each poll looks back by a [`GRACE`] interval: the event ID (UUIDv7) and `occurred_at` are assigned at
//! WRITE time, while an event only becomes visible at COMMIT time. A transaction opened earlier and committed
//! later can carry an earlier timestamp than an event already broadcast; polling back `GRACE` and
//! de-duplicating by already-broadcast IDs does not lose it.
//!
//! **At-least-once** delivery: reconnecting with `Last-Event-ID` resends events within `GRACE` before
//! that event; the client de-duplicates by `id`.

use crate::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Order, Query};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};
use uuid::Uuid;

use super::table_name;
use crate::access::{Permission, Principal, Realm, Scope};
use crate::database::Database;
use crate::error::{Error, ErrorKind, FieldError};
use crate::tenancy::{OrgTree, PlacementId, TenantContext, TenantId};

mod config;
mod connection;
mod read;

pub(crate) use config::StreamConfig;
use connection::Connection;
pub(crate) use connection::{Frames, Recheck};

/// Look back this far on each poll (see the top of the file): write transactions must be short (data rules), so
/// 5 seconds between writing the event and committing is more than enough.
pub(crate) const GRACE: Duration = Duration::from_secs(5);
/// Delivered events are kept this long and then cleaned up (`KEEP_DELIVERED` of the dispatcher); reconnecting
/// with an older ID makes the client receive `reset` (reload state) instead of a backfill.
const RETENTION: SignedDuration = SignedDuration::from_hours(24 * 7);
/// A connection lives at most this long and then the server closes it; the client reconnects with
/// `Last-Event-ID`. Credentials and permissions are re-evaluated far more often (`AUTOXIDE_EVENTS_RECHECK_SECONDS`).
pub(crate) const LIFETIME: Duration = Duration::from_secs(30 * 60);
/// Backfills at most this many events after a reconnect (`Last-Event-ID`); beyond that, `reset` is sent.
const BACKFILL_MAX: usize = 10_000;
/// Backfills at most this many events after a connection fell behind the live broadcast; beyond that, `reset`.
/// Far smaller than [`BACKFILL_MAX`]: falling behind can be caused by another tenant's burst, and must not make every
/// lagging connection read much.
const LAG_BACKFILL_MAX: usize = 1_000;
/// Each query fetches at most this many rows of a table (repeating until exhausted).
const PAGE: u64 = 500;
/// The shared poll stops reading one database in a round after the batch that reaches this many new events (so at most
/// this plus one batch); a larger burst is read over the next rounds (run at once, without waiting for the poll interval), so memory does not grow with the burst.
const POLL_MAX: usize = 10_000;
/// Most event IDs the shared poll keeps per database after a round to skip events broadcast already (those it may read
/// again: IDs from [`GRACE`] before the previous round's start). Only when more events than this have IDs in that span
/// (`GRACE` plus a poll interval and a round) are the oldest forgotten; those are broadcast again by each round that
/// reads them until the span moves past them (delivery is at least once).
const SEEN_MAX: usize = 50_000;
/// Most event IDs one connection remembers to skip events sent already (backfill and live broadcast overlap); past it
/// the oldest are forgotten, as with [`SEEN_MAX`].
const DELIVERED_MAX: usize = 2 * BACKFILL_MAX;
/// Number of events the hub's broadcaster holds for slow connections; a connection that falls further
/// behind backfills from the database.
const BROADCAST_CAPACITY: usize = 4096;
/// Maximum number of `names` entries per connection.
const MAX_NAMES: usize = 50;
/// Frames waiting for a slow client, per connection. Each is checked against the caller's current filter again when it
/// leaves the buffer ([`Frames::recv`]), so a frame queued before a recheck narrowed the filter is not sent.
const FRAME_BUFFER: usize = 256;

/// An event sent through the stream: the same shape as the `data:` of each SSE frame.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct StreamedEvent {
    pub id: Uuid,
    pub name: String,
    pub occurred_at: Timestamp,
    pub subject: Option<String>,
    pub actor_kind: String,
    pub payload: serde_json::Value,
    #[serde(skip)]
    pub tenant_id: Uuid,
    #[serde(skip)]
    pub actor_user_id: Option<Uuid>,
    /// The organization node the event is about (only for events declared `about_unit`, read like
    /// `Delivered::org_id`); `None`: about the whole tenant or no node.
    #[serde(skip)]
    pub org_id: Option<Uuid>,
    /// People named in the payload's `audience` field (removed from `payload`).
    #[serde(skip)]
    pub audience: Vec<Uuid>,
}

/// A frame sent to the client.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Frame {
    Event(Arc<StreamedEvent>),
    /// The event to backfill has been cleaned up (or there are too many): the client reloads state through
    /// REST.
    Reset,
    /// The client read nothing for too long while frames waited: the stream ends; the client reconnects with
    /// `Last-Event-ID`.
    TooSlow,
}

/// The stream hub of one process. Cheap to clone (the same hub).
#[derive(Clone)]
pub struct StreamHub(Arc<Hub>);

struct Hub {
    config: StreamConfig,
    /// Streamable events: name -> (emitting module, who may receive it).
    events: BTreeMap<&'static str, (&'static str, Access)>,
    sender: broadcast::Sender<Arc<StreamedEvent>>,
    sources: Mutex<HashMap<PlacementId, Source>>,
    counts: Mutex<Counts>,
    closed: watch::Sender<bool>,
    poller_started: std::sync::atomic::AtomicBool,
}

/// A database that has listeners.
struct Source {
    database: Database,
    listeners: usize,
    position: Position,
    /// IDs broadcast that a later poll may read again (within `GRACE` of where it starts), in ID order.
    seen: BTreeSet<Uuid>,
}

/// Where the shared poll of one database is.
#[derive(Debug, Clone, Copy, Default)]
struct Position {
    /// Start time of the previous round (`None`: never polled); a new round reads again from it minus `GRACE` (or
    /// carries on after `high`, when that is earlier).
    since: Option<Timestamp>,
    /// Highest event ID read so far (`None`: none yet). New events are those above it; the IDs below are only read
    /// again from `since` minus `GRACE` (late commits), so how long rounds take never makes one read again what is
    /// further back.
    high: Option<Uuid>,
}

#[derive(Default)]
struct Counts {
    total: usize,
    /// Streams of end users (also counted in `total`).
    end_users: usize,
    tenants: HashMap<(TenantId, Realm), usize>,
    holders: HashMap<(TenantId, Holder), usize>,
}

/// Who holds a stream, for the connection limits: the kind of account, the person, and whether the stream comes
/// through an API key - a person's keys together have one share, apart from their sign-in sessions (one share per key
/// would let one person with many keys take a whole tenant's streams).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Holder {
    realm: Realm,
    user: Uuid,
    via_key: bool,
}

impl Holder {
    pub(crate) fn of(principal: &Principal) -> Self {
        Holder {
            realm: principal.realm(),
            user: principal.user_id(),
            via_key: principal.api_key_id().is_some(),
        }
    }
}

/// Who may receive a streamable event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Holders of `permission` ([`EventInfo::streamable`](super::EventInfo::streamable)); with `audience`, also the
    /// people the payload names in `audience` ([`EventInfo::to_audience`](super::EventInfo::to_audience)). `unit`:
    /// the event is declared [`about_unit`](super::EventInfo::about_unit), so it carries its node (`org_id`).
    Permission { permission: Permission, audience: bool, unit: bool },
    /// The person the payload names as its `recipient`, alone
    /// ([`EventInfo::to_recipient`](super::EventInfo::to_recipient)).
    Recipient,
}

/// How much of an event the caller may see. Except for `Recipient`, an API key bound to a unit (fence) also sees only
/// events about a node of its branch ([`StreamFilter::branch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Every event of the same tenant (permission at `tenant` depth).
    Tenant,
    /// Only events caused by the caller: a permission narrower than `tenant` (a unit, a branch) is not matched
    /// against the event's node, so it sees only its own actions - never another branch's records. Events
    /// declaring `to_audience`: also events naming the caller in `audience`.
    Own,
    /// No permission for the event, but the event declares `to_audience`: only events naming the caller
    /// in `audience` (e.g. an end user receiving replies in their own conversation).
    Audience,
    /// An event declared `to_recipient`: only the events whose `recipient` is the caller, whatever their
    /// permissions - through every credential of theirs (like reading one's own inbox over REST).
    Recipient,
}

/// A connection's filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamFilter {
    tenant: Uuid,
    user: Uuid,
    names: HashMap<&'static str, Reach>,
    /// The caller is an API key bound to a unit (fence): the nodes of that branch. Events that need a permission (or
    /// reach the people they name) pass only when about one of these nodes; an event naming no node - about the
    /// whole tenant, or not declared `about_unit` - does not pass.
    branch: Option<Arc<HashSet<Uuid>>>,
}

impl StreamFilter {
    fn admits(&self, event: &StreamedEvent) -> bool {
        if event.tenant_id != self.tenant {
            return false;
        }
        let in_branch = || match &self.branch {
            None => true,
            Some(branch) => event.org_id.is_some_and(|org| branch.contains(&org)),
        };
        let named = || event.audience.contains(&self.user);
        match self.names.get(event.name.as_str()) {
            Some(Reach::Recipient) => named(),
            Some(Reach::Tenant) => in_branch(),
            Some(Reach::Own) => in_branch() && (event.actor_user_id == Some(self.user) || named()),
            Some(Reach::Audience) => in_branch() && named(),
            None => false,
        }
    }

    /// The person whose own `to_recipient` events this filter receives, when it names any such event.
    fn recipient(&self) -> Option<Uuid> {
        self.names.values().any(|reach| *reach == Reach::Recipient).then_some(self.user)
    }
}

impl StreamHub {
    /// A hub for the streamable events in `catalog`.
    pub(crate) fn new(config: StreamConfig, catalog: &super::EventCatalog) -> Self {
        let mut events: BTreeMap<&'static str, (&'static str, Access)> = catalog
            .streamable()
            .into_iter()
            // Event mang dữ liệu cá nhân (`EventInfo::personal`) không bao giờ đi qua luồng: một permission không nói
            // được "cả hai".
            .filter(|(_, event)| event.personal_permission().is_none())
            .filter_map(|(module, event)| {
                event.stream_permission().map(|permission| {
                    let unit = event.scope() == Some(super::EventScope::Unit);
                    let access =
                        Access::Permission { permission, audience: event.has_audience(), unit };
                    (event.name(), (module, access))
                })
            })
            .collect();
        // Event chỉ tới người nhận (`EventInfo::to_recipient`): danh mục đã chặn nó khai thêm `streamable`, nên không
        // đè lên dòng nào ở trên.
        events.extend(
            catalog
                .for_recipient()
                .into_iter()
                .map(|(module, event)| (event.name(), (module, Access::Recipient))),
        );
        let (sender, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (closed, _) = watch::channel(false);
        StreamHub(Arc::new(Hub {
            config,
            events,
            sender,
            sources: Mutex::new(HashMap::new()),
            counts: Mutex::new(Counts::default()),
            closed,
            poller_started: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// Closes every open stream and accepts no new ones - called when the process starts shutting down
    /// (graceful shutdown), so the server does not wait for connections that never end on their own. Clients
    /// reconnect to another server with `Last-Event-ID`.
    // Chỉ binary gọi (qua `crate::unstable::event`): tắt feature `unstable` thì không ai gọi.
    #[cfg_attr(not(feature = "unstable"), allow(dead_code))]
    pub fn close(&self) {
        let _ = self.0.closed.send(true);
    }

    pub(crate) fn enabled(&self) -> bool {
        self.0.config.enabled
    }

    /// The interval at which open streams re-evaluate credentials and permissions.
    pub(crate) fn recheck(&self) -> Duration {
        self.0.config.recheck
    }

    /// Number of streams open in this process.
    // Chỉ binary gọi (qua `crate::unstable::event`): tắt feature `unstable` thì không ai gọi.
    #[cfg_attr(not(feature = "unstable"), allow(dead_code))]
    pub fn open_streams(&self) -> usize {
        lock(&self.0.counts).total
    }

    /// Validates `names` (`module.action` or `module.*`) and the permissions of `principal`, producing a
    /// filter.
    pub(crate) async fn filter(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        names: &str,
    ) -> Result<StreamFilter, Error> {
        let patterns: Vec<&str> =
            names.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();
        if patterns.is_empty() || patterns.len() > MAX_NAMES {
            return Err(Error::validation(vec![
                FieldError::new(
                    "names",
                    "invalid",
                    "give 1 to {max} event names, comma-separated (`module.event` or `module.*`)",
                )
                .with_param("max", MAX_NAMES),
            ]));
        }
        let mut chosen: HashMap<&'static str, Reach> = HashMap::new();
        // Permission thiếu đầu tiên: báo khi không còn event nào người gọi được xem.
        let mut denied: Option<Permission> = None;
        for pattern in patterns {
            let matched: Vec<(&'static str, Access)> = match pattern.strip_suffix(".*") {
                Some(module) => self
                    .0
                    .events
                    .iter()
                    .filter(|(_, (owner, _))| *owner == module)
                    .map(|(name, (_, access))| (*name, *access))
                    .collect(),
                None => self
                    .0
                    .events
                    .get_key_value(pattern)
                    .map(|(name, (_, access))| (*name, *access))
                    .into_iter()
                    .collect(),
            };
            if matched.is_empty() {
                return Err(unknown_event(pattern));
            }
            let exact = !pattern.ends_with(".*");
            for (name, access) in matched {
                let (permission, audience) = match access {
                    Access::Permission { permission, audience, .. } => (permission, audience),
                    // Tin của chính người gọi: không cần permission nào, cũng không ai khác nhận được, kể cả người có
                    // quyền ở cả khách.
                    Access::Recipient => {
                        chosen.insert(name, Reach::Recipient);
                        continue;
                    }
                };
                match reach(principal, &permission) {
                    Some(reach) => {
                        chosen.insert(name, reach);
                    }
                    // Không có permission nhưng event tới người được nêu tên: chỉ nhận phần của mình.
                    None if audience => {
                        chosen.insert(name, Reach::Audience);
                    }
                    // Xin đích danh một event không có quyền xem: báo rõ permission thiếu.
                    None if exact => return Err(permission_error(principal, &permission)),
                    None => {
                        denied.get_or_insert(permission);
                    }
                }
            }
        }
        if chosen.is_empty()
            && let Some(permission) = denied
        {
            return Err(permission_error(principal, &permission));
        }
        // Key gắn một đơn vị (rào): nạp các nút của nhánh một lần (nạp lại ở mỗi lần xét lại, nên cây đổi cũng có hiệu
        // lực trong một chu kỳ). Chỉ cần khi có event không phải tin riêng của người gọi.
        let branch = match principal.fence() {
            Some(fence) if chosen.values().any(|reach| *reach != Reach::Recipient) => {
                // Dữ liệu quyết định phân quyền: đọc bản mới nhất (không bản sao trễ).
                let latest = crate::db::Raw::of(tenant.database().fresh_connection());
                let nodes = OrgTree::descendants(&latest, tenant.id(), &[fence]).await?;
                let mut branch: HashSet<Uuid> = nodes.iter().map(|node| node.as_uuid()).collect();
                branch.insert(fence.as_uuid());
                Some(Arc::new(branch))
            }
            _ => None,
        };
        Ok(StreamFilter {
            tenant: tenant.id().as_uuid(),
            user: principal.user_id(),
            names: chosen,
            branch,
        })
    }

    /// Opens a stream: frames come out through the returned channel, until the client disconnects, the hub
    /// closes or [`LIFETIME`] runs out. `last_event_id`: backfill from after that event. Exceeding the
    /// connection limit -> 429.
    ///
    /// `recheck` runs every [`recheck`](Self::recheck) interval (SSE: authenticates the request again and rebuilds
    /// the filter): its filter replaces the connection's, and an error (credentials no longer hold, nothing may be
    /// received any more) closes the stream.
    pub(crate) fn open(
        &self,
        tenant: &TenantContext,
        holder: Holder,
        filter: StreamFilter,
        last_event_id: Option<Uuid>,
        recheck: Recheck,
    ) -> Result<Frames, Error> {
        if self.is_closed() {
            return Err(Error::unavailable(
                "shutting_down",
                "The server is shutting down. Connect again; another server will answer.",
            ));
        }
        let ticket = self.admit(tenant.id(), holder)?;
        Ok(self.attach_stream(tenant, filter, last_event_id, ticket, recheck))
    }

    /// The hub is closed (the process is shutting down).
    pub(crate) fn is_closed(&self) -> bool {
        *self.0.closed.borrow()
    }

    fn attach_stream(
        &self,
        tenant: &TenantContext,
        filter: StreamFilter,
        last_event_id: Option<Uuid>,
        ticket: Ticket,
        recheck: Recheck,
    ) -> Frames {
        let source = self.attach(tenant);
        // Đăng ký nhận TRƯỚC khi đọc bù: event phát trong lúc đọc bù không lọt giữa hai bên.
        let live = self.0.sender.subscribe();
        self.start_poller();
        let (sender, receiver) = mpsc::channel(FRAME_BUFFER);
        let queue = Arc::new(Mutex::new(receiver));
        let too_slow = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Client nối lại đã có event `Last-Event-ID`: coi như đã gửi, kẻo bản phát trực tiếp của
        // chính event đó đến trễ (poller chưa phát lúc client ngắt) lại gửi lần nữa.
        let delivered: BTreeSet<Uuid> = last_event_id.into_iter().collect();
        let filter = Arc::new(filter);
        let current = Arc::new(Mutex::new(Some(filter.clone())));
        let connection = Connection {
            hub: self.clone(),
            database: tenant.database().clone(),
            filter,
            current: current.clone(),
            live,
            closed: self.0.closed.subscribe(),
            deadline: tokio::time::Instant::now() + LIFETIME,
            opened: Timestamp::now(),
            heard: None,
            sender,
            delivered,
            resume_after: last_event_id,
            recheck,
            recheck_due: tokio::time::Instant::now() + self.recheck(),
            recheck_failures: 0,
            queue: queue.clone(),
            too_slow: too_slow.clone(),
            _source: source,
        };
        tokio::spawn(connection.run());
        Frames { queue, current, too_slow, _ticket: ticket }
    }

    /// Reserves a slot within the connection limits (returned when the ticket is dropped). End users have their own
    /// limits, apart from staff: they can never take the streams staff need, in a tenant or on the server.
    fn admit(&self, tenant: TenantId, holder: Holder) -> Result<Ticket, Error> {
        let config = &self.0.config;
        let mut counts = lock(&self.0.counts);
        let end_user = holder.realm == Realm::EndUser;
        let in_tenant = counts.tenants.get(&(tenant, holder.realm)).copied().unwrap_or(0);
        let of_holder = counts.holders.get(&(tenant, holder)).copied().unwrap_or(0);
        // Không có trần theo IP: sau NAT / proxy nhiều người chung một IP, và IP thật còn tuỳ cấu hình proxy tin cậy.
        let tenant_limit =
            if end_user { config.max_end_users_per_tenant } else { config.max_per_tenant };
        let limit = if of_holder >= config.max_per_user {
            Some(config.max_per_user)
        } else if in_tenant >= tenant_limit {
            Some(tenant_limit)
        } else if end_user && counts.end_users >= config.end_user_connections() {
            Some(config.end_user_connections())
        } else if counts.total >= config.max_connections {
            Some(config.max_connections)
        } else {
            None
        };
        if let Some(limit) = limit {
            metrics::counter!("kernel_event_streams_refused_total").increment(1);
            return Err(Error::new(
                ErrorKind::TooManyRequests,
                "kernel.stream_too_many",
                "Too many event streams are open ({limit}). Close some before opening another.",
            )
            .with_param("limit", limit));
        }
        counts.total += 1;
        if end_user {
            counts.end_users += 1;
        }
        *counts.tenants.entry((tenant, holder.realm)).or_default() += 1;
        *counts.holders.entry((tenant, holder)).or_default() += 1;
        metrics::gauge!("kernel_event_streams_open").set(counts.total as f64);
        Ok(Ticket { hub: self.clone(), tenant, holder })
    }

    /// Adds a listener for the database of tenant `tenant`.
    fn attach(&self, tenant: &TenantContext) -> Attachment {
        let placement = tenant.placement();
        let mut sources = lock(&self.0.sources);
        let source = sources.entry(placement).or_insert_with(|| Source {
            database: tenant.database().clone(),
            listeners: 0,
            position: Position::default(),
            seen: BTreeSet::new(),
        });
        source.listeners += 1;
        Attachment { hub: self.clone(), placement }
    }

    /// Runs the shared polling loop (once per process, starting from the first connection).
    fn start_poller(&self) {
        use std::sync::atomic::Ordering;
        if self.0.poller_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = self.clone();
        tokio::spawn(async move {
            let mut closed = hub.0.closed.subscribe();
            let mut wait = hub.0.config.poll;
            loop {
                tokio::select! {
                    _ = closed.wait_for(|closed| *closed) => return,
                    () = tokio::time::sleep(wait) => {}
                }
                wait = match hub.poll_once().await {
                    // Đợt lớn chưa đọc hết: đọc tiếp ngay (vẫn nhường luồng cho việc khác), không chờ nhịp hỏi vòng.
                    Ok(true) => Duration::ZERO,
                    Ok(false) => hub.0.config.poll,
                    Err(error) => {
                        tracing::warn!(error = %error, "cannot read events for the event streams; retrying");
                        hub.0.config.poll
                    }
                };
            }
        });
    }
}

/// A slot reserved within the connection limit; dropping it returns the slot.
pub(crate) struct Ticket {
    hub: StreamHub,
    tenant: TenantId,
    holder: Holder,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut counts = lock(&self.hub.0.counts);
        counts.total = counts.total.saturating_sub(1);
        if self.holder.realm == Realm::EndUser {
            counts.end_users = counts.end_users.saturating_sub(1);
        }
        decrement(&mut counts.tenants, (self.tenant, self.holder.realm));
        decrement(&mut counts.holders, (self.tenant, self.holder));
        metrics::gauge!("kernel_event_streams_open").set(counts.total as f64);
    }
}

/// A listener of a database; dropping it removes it.
struct Attachment {
    hub: StreamHub,
    placement: PlacementId,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if let Some(source) = lock(&self.hub.0.sources).get_mut(&self.placement) {
            source.listeners = source.listeners.saturating_sub(1);
        }
    }
}

fn decrement<K: std::hash::Hash + Eq>(map: &mut HashMap<K, usize>, key: K) {
    if let Some(count) = map.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            map.remove(&key);
        }
    }
}

/// A "poisoned" mutex (a thread panicked while holding it) is still used: the data inside is only counters
/// and sets of IDs, with no invariant broken halfway.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keeps at most `max` IDs of `ids`, forgetting the smallest (UUIDv7: the oldest).
fn forget_oldest(ids: &mut BTreeSet<Uuid>, max: usize) {
    while ids.len() > max {
        ids.pop_first();
    }
}

fn grace() -> SignedDuration {
    SignedDuration::try_from(GRACE).unwrap_or_else(|_| SignedDuration::from_secs(5))
}

/// The smallest UUIDv7 of millisecond `at`: compares IDs (primary key, indexed) instead of `occurred_at`
/// (not indexed) - a UUIDv7 starts with its creation time, ordered by bytes on both databases.
fn lowest_id_at(at: Timestamp) -> Uuid {
    let millis = u128::try_from(at.as_unix_millis()).unwrap_or(0);
    Uuid::from_u128(millis << 80)
}

/// The creation time recorded in UUIDv7 `id`.
fn time_of(id: Uuid) -> Option<Timestamp> {
    let (seconds, nanos) = id.get_timestamp()?.to_unix();
    Timestamp::from_unix(i64::try_from(seconds).ok()?, nanos)
}

/// How far the caller sees an event that needs `permission`; `None`: does not see it.
fn reach(principal: &Principal, permission: &Permission) -> Option<Reach> {
    // `grants()` đã đóng permission bị rào của key chỉ bản ghi đã chọn (luồng không xét chia sẻ). Rào đơn vị của key
    // áp riêng ở `StreamFilter::admits` (nhánh của rào): quyền cả khách sau rào = mọi event trong nhánh, như REST.
    let grants = principal.grants(permission);
    if grants.is_empty() {
        None
    } else if grants.iter().any(|grant| grant.scope == Scope::Tenant) {
        Some(Reach::Tenant)
    } else {
        Some(Reach::Own)
    }
}

fn permission_error(principal: &Principal, permission: &Permission) -> Error {
    // Có permission mà không có grant nào ở đây: key chỉ bản ghi đã chọn (permission của loại chia sẻ được) — luồng
    // không xét chia sẻ nên đóng; báo như ngoài phạm vi, không phải lỗi máy chủ.
    principal.require(permission).err().unwrap_or_else(|| {
        Error::forbidden(
            "permission_denied",
            "This action needs the permission `{permission}`. Ask an administrator for a role that \
             has it.",
        )
        .with_param("permission", permission.name())
        .with_reason("records_only_key")
    })
}

fn unknown_event(name: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "kernel.stream_unknown_event",
        "Event `{name}` does not exist or cannot be streamed. The module catalog \
         (`GET /api/v1/kernel/modules`) lists each event with its `stream_permission`.",
    )
    .with_param("name", name)
}

/// The error code when the stream is disabled by configuration.
pub(crate) fn disabled() -> Error {
    Error::not_found(
        "kernel.stream_disabled",
        "Event streaming is not enabled on this server (`AUTOXIDE_EVENTS_STREAM`).",
    )
}

/// The ID in `Last-Event-ID` (or `last_event_id`); wrong format -> a `validation` error.
pub(crate) fn parse_last_event_id(raw: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        Error::validation(vec![FieldError::new(
            "last_event_id",
            "invalid",
            "must be the `id` of an event you received",
        )])
    })
}

#[cfg(test)]
mod tests;
