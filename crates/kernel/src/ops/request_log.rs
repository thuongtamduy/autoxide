//! Per-tenant request log: a technical desk for developers and operators to see who
//! (a person, an API key, an agent) called what, and with what result.
//!
//! - Table `kernel_request_log`, tenant level. Each row: time, user, API key, `actor_kind`, method, **route
//!   template** (`/api/v1/auth/users/{id}`, with no real ID), status, error `code`, processing time,
//!   `Idempotency-Key`, `approval_id`, `request_id`, `trace_id`, and the route into the tenant: `access`
//!   ([`AccessPath`](crate::access::AccessPath) name) with `access_id` (the delegation or support grant), and
//!   `view_session_id` for a "view as" session. Every call made under one support grant or one "view as" session is
//!   listed with the filter `access_id` / `view_session_id`. It stores no request body, authentication
//!   header or query string (they may contain personal data).
//! - MCP commands: one row per tool call, path `mcp:<tool name>`, method `MCP`, with no parameters logged. The
//!   enclosing `POST /mcp` request is not logged separately (the tool's row is enough).
//! - Only authenticated requests are logged: public requests (storefront pages) are not the technical desk's
//!   business, and logging them would make the table grow with page views.
//! - Writing is **asynchronous**: the HTTP layer pushes rows into a bounded in-memory queue ([`QUEUE`] rows),
//!   and a background task gathers and writes them in batches. When the queue is full the row is dropped
//!   (counted by `kernel_request_log_dropped_total`) rather than slowing the request — except the row of a call under
//!   a delegation, a support grant or a "view as" session, which the tenant must be able to trace: it waits for room
//!   in the background, up to [`TRACED_WAIT`] (the request does not wait; at most [`TRACED_WAITERS`] rows wait at once),
//!   and only then is dropped, counted by
//!   `kernel_request_log_traced_dropped_total` with a warning in the server log. When the server stops, rows still in
//!   the queue may be lost; this is a log, not business data.
//! - Successful reads (`GET`, `HEAD`, `OPTIONS`) follow `AUTOXIDE_REQUEST_LOG_READS`: by default (`auto`) they are not
//!   logged for a tenant whose database is SQLite, where every row waits for the one writer; writes, errors,
//!   MCP tool calls and every REST call or MCP tool call under a delegation, a support grant or a "view as" session
//!   are always logged. MCP resource and prompt reads are not logged (they hold no tenant data).
//!   A call kept from the tenant ([`Principal::is_concealed`]) is never logged.
//! - Retention `AUTOXIDE_REQUEST_LOG_DAYS` (default 14, `0` turns it off): each row carries `expires_at`; the
//!   writer task deletes the expired rows of every database at startup and then every hour, whether or not the
//!   database receives new rows. With `0` nothing is logged, and the rows logged before are deleted once at startup.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::access::{AccessPath, ActorKind, Permission, Principal};
use crate::config::RequestLogReads;
use crate::db::{Record as _, TenantKey};
use crate::error::Error;
use crate::tenancy::{DatabaseRegistry, TenantContext, TenantId};

mod read;
#[cfg(test)]
mod tests;

pub(crate) use read::{routes, tools};

/// Reading the technical desk: the request log.
pub const DEVTOOLS_READ: Permission = Permission::new(
    "kernel.devtools.read",
    "See the developer tools of the tenant: the log of API and MCP calls.",
);

/// Actions on the technical desk: resending a webhook delivery, rerunning a failed job.
pub const DEVTOOLS_MANAGE: Permission = Permission::new(
    "kernel.devtools.manage",
    "Act from the developer tools: redeliver webhooks and run failed jobs again.",
);

/// Maximum rows waiting to be written in memory.
const QUEUE: usize = 10_000;
/// Maximum rows per write.
const BATCH: usize = 200;
/// Expired rows of every database are deleted at startup and then this often.
const PRUNE_EVERY: StdDuration = StdDuration::from_secs(3600);
/// How long the row of a call under a delegation, a support grant or a "view as" session waits for room in a full
/// queue before it is dropped. A full queue means the database writes slower than calls arrive; the writer frees
/// [`BATCH`] rows per `INSERT` (a few milliseconds each), so a few seconds cover a passing stall, while a database that
/// stays stuck does not pile up waiting rows without end.
const TRACED_WAIT: StdDuration = StdDuration::from_secs(5);
/// At most this many such rows wait at once; one more is dropped at once (counted the same way). Bounds the waiting
/// tasks when a database stays stuck under many delegated calls: a tenth of [`QUEUE`], a few hundred KB.
const TRACED_WAITERS: usize = QUEUE / 10;
/// Method of the row that records an MCP command.
pub(crate) const MCP_METHOD: &str = "MCP";

/// A row of the table `kernel_request_log`.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_request_log", scope = tenant)]
pub(crate) struct LogRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub at: Timestamp,
    pub expires_at: Timestamp,
    pub actor_kind: String,
    pub user_id: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
    pub method: String,
    pub path: String,
    pub status: i32,
    pub code: Option<String>,
    pub duration_ms: i64,
    pub idempotency_key: Option<String>,
    pub approval_id: Option<Uuid>,
    pub request_id: Option<String>,
    pub trace_id: Option<String>,
    /// Name of the [`AccessPath`] into the tenant: `direct`, `delegation`, `support`…
    pub access: String,
    /// The delegation or support grant the caller entered through.
    pub access_id: Option<Uuid>,
    /// The "view as" session ([`Principal::view_session`]).
    pub view_session_id: Option<Uuid>,
}

// --- Ghi ------------------------------------------------------------------------------------

/// The caller of a request, filled in by the `Principal` / `TenantContext` extractor when it resolves.
#[derive(Default)]
struct Caller {
    tenant: Option<TenantContext>,
    user_id: Option<Uuid>,
    tenant_of_user: Option<TenantId>,
    api_key_id: Option<Uuid>,
    actor_kind: Option<ActorKind>,
    /// Access kept from the tenant: not logged.
    concealed: bool,
    access: AccessPath,
    /// Someone is viewing as the caller ([`Principal::is_viewing`]), with or without a named session.
    viewing: bool,
    view_session: Option<Uuid>,
}

/// A cell shared between the logging layer (placed into the request) and the extractor (fills it in). `Arc`
/// because axum copies the request's extensions into the part the handler receives: the copy still points to
/// the same cell.
#[derive(Clone, Default)]
pub(crate) struct CallerSlot(Arc<Mutex<Caller>>);

impl CallerSlot {
    /// Records the authenticated caller.
    pub(crate) fn note_principal(&self, principal: &Principal) {
        if let Ok(mut caller) = self.0.lock() {
            // "Xem như": người dùng của dòng nhật ký là người xem (người thật).
            caller.user_id = Some(principal.viewer().unwrap_or_else(|| principal.user_id()));
            caller.tenant_of_user = Some(principal.tenant_id());
            // Credential uỷ quyền (API key hay grant OAuth; loại người gọi phân biệt).
            caller.api_key_id = principal.credential_id();
            caller.actor_kind = Some(principal.actor_kind());
            caller.concealed = principal.is_concealed();
            caller.access = principal.access();
            caller.viewing = principal.is_viewing();
            caller.view_session = principal.view_session();
        }
    }

    /// This caller, or `outer` when nobody authenticated here.
    pub(crate) fn or(&self, outer: Option<OuterCaller>) -> CallerSlot {
        let known = self.0.lock().is_ok_and(|caller| caller.user_id.is_some());
        match outer {
            Some(OuterCaller(outer)) if !known => outer,
            _ => self.clone(),
        }
    }

    /// The "view as" session of the authenticated caller, for the `Autoxide-View-As` response header.
    pub(crate) fn view_session(&self) -> Option<Uuid> {
        self.0.lock().ok().and_then(|caller| caller.view_session)
    }

    /// Records the request's tenant.
    pub(crate) fn note_tenant(&self, tenant: &TenantContext) {
        if let Ok(mut caller) = self.0.lock() {
            caller.tenant = Some(tenant.clone());
        }
    }
}

/// The caller of the request this one runs inside (a write of a sync batch): its row is logged under them when a layer
/// refused it before finding out who calls.
#[derive(Clone)]
pub(crate) struct OuterCaller(pub(crate) CallerSlot);

/// A finished request waiting to be written.
pub(crate) struct Entry {
    tenant: Option<TenantContext>,
    tenant_id: TenantId,
    at: Timestamp,
    actor_kind: ActorKind,
    user_id: Uuid,
    api_key_id: Option<Uuid>,
    method: String,
    path: String,
    status: u16,
    code: Option<String>,
    duration: StdDuration,
    idempotency_key: Option<String>,
    approval_id: Option<Uuid>,
    request_id: Option<String>,
    trace_id: Option<String>,
    access: AccessPath,
    view_session: Option<Uuid>,
}

/// The part of the request that the HTTP layer knows (apart from the caller).
pub(crate) struct Finished {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub code: Option<String>,
    pub duration: StdDuration,
    pub idempotency_key: Option<String>,
    pub approval_id: Option<Uuid>,
    pub request_id: Option<String>,
    pub trace_id: Option<String>,
}

/// Counts and reports a traced row (delegation, support, "view as") the full queue did not take.
fn traced_dropped(access: &str) {
    metrics::counter!("kernel_request_log_traced_dropped_total").increment(1);
    tracing::warn!(
        access,
        "request log row of a delegated, support or view-as call dropped: the queue stayed full"
    );
}

/// Queue that writes the log; cheap to clone (only increments the channel's reference count).
#[derive(Clone)]
pub struct RequestLog {
    sender: mpsc::Sender<Entry>,
    reads: RequestLogReads,
    /// Backend of the main database: decides `auto` for a row whose tenant is not known in full.
    main_backend: crate::config::DatabaseBackend,
    /// [`TRACED_WAIT`]; shorter in tests.
    traced_wait: StdDuration,
    /// Free places for a waiting row ([`TRACED_WAITERS`]).
    waiters: Arc<tokio::sync::Semaphore>,
}

impl RequestLog {
    /// Turns the log on: `None` when `days == 0`, after starting a task that deletes the rows logged before (the
    /// log is off: nothing is kept). The writer task runs until every clone is dropped; it also deletes expired rows
    /// of every database at startup and then every hour. `reads`: which successful reads are kept
    /// (`AUTOXIDE_REQUEST_LOG_READS`).
    pub fn start(registry: DatabaseRegistry, days: u16, reads: RequestLogReads) -> Option<Self> {
        if days == 0 {
            tokio::spawn(async move { prune_all(&registry, None).await });
            return None;
        }
        let main_backend = registry.default_tenant().database().backend();
        let (sender, receiver) = mpsc::channel(QUEUE);
        tokio::spawn(write_loop(
            registry,
            receiver,
            SignedDuration::from_hours(24 * (i64::from(days))),
        ));
        Some(RequestLog {
            sender,
            reads,
            main_backend,
            traced_wait: TRACED_WAIT,
            waiters: Arc::new(tokio::sync::Semaphore::new(TRACED_WAITERS)),
        })
    }

    /// Whether a successful read of `tenant` is kept.
    fn keeps_reads(&self, tenant: Option<&TenantContext>) -> bool {
        match self.reads {
            RequestLogReads::All => true,
            RequestLogReads::None => false,
            // SQLite có đúng một kết nối ghi cho mọi lệnh ghi: mỗi dòng nhật ký của một lần đọc xếp hàng chung với
            // lệnh ghi thật của người dùng. Postgres ghi song song nên giữ đủ.
            _ => {
                let backend =
                    tenant.map_or(self.main_backend, |tenant| tenant.database().backend());
                backend != crate::config::DatabaseBackend::Sqlite
            }
        }
    }

    /// Pushes a finished request into the queue; with no authenticated caller it is skipped, and a successful
    /// read is skipped when [`RequestLogReads`] says so — never a call under a delegation, a support grant or a
    /// "view as" session.
    pub(crate) fn record(&self, slot: &CallerSlot, finished: Finished) {
        let read = matches!(finished.method.as_str(), "GET" | "HEAD" | "OPTIONS");
        let mut traced = false;
        let Some(entry) = slot.0.lock().ok().and_then(|caller| {
            // Thao tác của người vào bằng đường khác người vào thẳng (uỷ quyền, lần cấp hỗ trợ, "xem như") luôn ghi, kể
            // cả lần đọc: khách phải truy được từng thao tác của từng lần cấp. Lần cấp hỗ trợ và phiên xem hiếm; uỷ
            // quyền dùng hằng ngày thì thêm dòng cho người ghi duy nhất của SQLite — chấp nhận, vì người được uỷ quyền
            // làm thay người khác nên cần truy được như nhau. Bám `viewing` (không chỉ id phiên): module xác thực quên
            // đặt phiên thì lần đọc của người xem vẫn được ghi.
            traced = caller.access != AccessPath::Direct || caller.viewing;
            if caller.concealed
                || (read
                    && finished.status < 400
                    && !traced
                    && !self.keeps_reads(caller.tenant.as_ref()))
            {
                return None;
            }
            Some(Entry {
                tenant: caller.tenant.clone(),
                tenant_id: caller
                    .tenant
                    .as_ref()
                    .map(TenantContext::id)
                    .or(caller.tenant_of_user)?,
                at: Timestamp::now(),
                actor_kind: caller.actor_kind?,
                user_id: caller.user_id?,
                api_key_id: caller.api_key_id,
                method: finished.method,
                path: finished.path,
                status: finished.status,
                code: finished.code,
                duration: finished.duration,
                idempotency_key: finished.idempotency_key,
                approval_id: finished.approval_id,
                request_id: finished.request_id,
                trace_id: finished.trace_id,
                access: caller.access,
                view_session: caller.view_session,
            })
        }) else {
            return;
        };
        match self.sender.try_send(entry) {
            Ok(()) => {}
            // Dòng có dấu vết (uỷ quyền, hỗ trợ, "xem như"): khách phải truy được từng thao tác — chờ chỗ trống ở nền, có
            // hạn, request không chờ. Hết hạn mới bỏ, có số đo và log cảnh báo riêng.
            Err(mpsc::error::TrySendError::Full(entry)) if traced => {
                let access = entry.access.as_str();
                // Số dòng chờ có trần: database kẹt hẳn dưới nhiều lời gọi uỷ quyền thì không dồn task vô hạn.
                let Ok(place) = Arc::clone(&self.waiters).try_acquire_owned() else {
                    traced_dropped(access);
                    return;
                };
                let sender = self.sender.clone();
                let wait = self.traced_wait;
                tokio::spawn(async move {
                    if !matches!(tokio::time::timeout(wait, sender.send(entry)).await, Ok(Ok(()))) {
                        traced_dropped(access);
                    }
                    drop(place);
                });
            }
            Err(_) => metrics::counter!("kernel_request_log_dropped_total").increment(1),
        }
    }

    /// Records an MCP command (`mcp:<tool>`), in the same queue as REST.
    pub(crate) fn record_tool(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        tool: &str,
        code: Option<String>,
        duration: StdDuration,
        request_id: Option<String>,
    ) {
        let slot = CallerSlot::default();
        slot.note_principal(principal);
        slot.note_tenant(tenant);
        self.record(
            &slot,
            Finished {
                method: MCP_METHOD.to_owned(),
                path: format!("mcp:{tool}"),
                status: if code.is_some() { 400 } else { 200 },
                code,
                duration,
                idempotency_key: None,
                approval_id: None,
                request_id,
                trace_id: None,
            },
        );
    }
}

/// A trustworthy header value to record: short, visible characters only.
pub(crate) fn header_text(value: Option<&axum::http::HeaderValue>, max: usize) -> Option<String> {
    let text = value?.to_str().ok()?.trim();
    (!text.is_empty() && text.len() <= max && text.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| text.to_owned())
}

async fn write_loop(
    registry: DatabaseRegistry,
    mut receiver: mpsc::Receiver<Entry>,
    keep: SignedDuration,
) {
    // Dọn theo nhịp riêng, không theo lần ghi: database không còn dòng mới (khách ngừng dùng) vẫn được dọn. Dọn lúc
    // khởi động làm thẳng ở đây, không dựa vào lần `tick` đầu của `interval`: lần đó có thể chưa sẵn sàng ở lần poll
    // đầu (bộ hẹn giờ làm tròn theo mili giây), và nếu kênh đã đóng thì vòng lặp thoát trước khi nó tới — bỏ sót lần
    // dọn khởi động. Một câu xoá mỗi database dọn mọi khách trên đó (dọn theo khách thì số câu tăng theo số khách).
    prune_all(&registry, Some(Timestamp::now())).await;
    let mut prune_tick =
        tokio::time::interval_at(tokio::time::Instant::now() + PRUNE_EVERY, PRUNE_EVERY);
    prune_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut batch = Vec::with_capacity(BATCH);
    loop {
        // `biased`: tới giờ dọn thì dọn trước khi ghi lô kế (thứ tự cố định, test đếm được câu xoá).
        tokio::select! {
            biased;
            _ = prune_tick.tick() => prune_all(&registry, Some(Timestamp::now())).await,
            received = receiver.recv_many(&mut batch, BATCH) => {
                if received == 0 {
                    break;
                }
                write_batch(&registry, batch.drain(..), keep).await;
            }
        }
    }
}

/// Writes a batch of rows: one multi-row `INSERT` per tenant, on its database.
async fn write_batch(
    registry: &DatabaseRegistry,
    batch: impl Iterator<Item = Entry>,
    keep: SignedDuration,
) {
    let mut by_tenant: HashMap<TenantId, Vec<Entry>> = HashMap::new();
    for entry in batch {
        by_tenant.entry(entry.tenant_id).or_default().push(entry);
    }
    for (tenant_id, entries) in by_tenant {
        let tenant = match entries.iter().find_map(|entry| entry.tenant.clone()) {
            Some(tenant) => tenant,
            None => match registry.tenant(tenant_id).await {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant_id, error = %error, "request log: tenant not found");
                    continue;
                }
            },
        };
        if let Err(error) = write(&tenant, entries, keep).await {
            tracing::warn!(tenant_id = %tenant_id, error = %error, "request log not written");
        }
    }
}

/// Deletes the rows expired before `before` (`None`: every row) of every database. Errors are logged: the next pass
/// tries again.
async fn prune_all(registry: &DatabaseRegistry, before: Option<Timestamp>) {
    let databases = match registry.databases().await {
        Ok(databases) => databases,
        Err(error) => {
            tracing::warn!(error = %error, "request log not pruned: databases unknown");
            return;
        }
    };
    for (placement, _, database) in databases {
        match prune(&database, before).await {
            Ok(deleted) if deleted > 0 => {
                tracing::info!(placement = %placement, deleted, "request log rows deleted");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(placement = %placement, error = %error, "request log not pruned");
            }
        }
    }
}

async fn write(
    tenant: &TenantContext,
    entries: Vec<Entry>,
    keep: SignedDuration,
) -> Result<(), Error> {
    let rows = entries.into_iter().map(|entry| LogRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        at: entry.at,
        expires_at: entry.at + keep,
        actor_kind: entry.actor_kind.as_str().to_owned(),
        user_id: Some(entry.user_id),
        api_key_id: entry.api_key_id,
        method: entry.method,
        path: entry.path.chars().take(300).collect(),
        status: i32::from(entry.status),
        code: entry.code.map(|code| code.chars().take(200).collect()),
        duration_ms: <i64 as TryFrom<u128>>::try_from(entry.duration.as_millis())
            .unwrap_or(i64::MAX),
        idempotency_key: entry.idempotency_key,
        approval_id: entry.approval_id,
        request_id: entry.request_id,
        trace_id: entry.trace_id,
        access: entry.access.as_str().to_owned(),
        access_id: entry.access.id(),
        view_session_id: entry.view_session,
    });
    let write = tenant.db().begin_write().await?;
    write.insert_many(rows).exec().await?;
    write.commit().await
}

/// Deletes the rows of `database` (every tenant on that database) that expired before `before`; `None`: every row (the
/// log is turned off).
pub(crate) async fn prune(
    database: &crate::database::Database,
    before: Option<Timestamp>,
) -> Result<u64, Error> {
    // tenant-scope: hạn lưu như nhau cho mọi khách; dọn mọi khách trên database này, theo lô tự commit (lần dọn đầu
    // sau khi máy nghỉ lâu không giữ người ghi duy nhất của SQLite trong một câu khổng lồ).
    let expired = match before {
        Some(before) => {
            Condition::all().add(Expr::col(Alias::new(LogRow::EXPIRES_AT.name())).lt(before))
        }
        None => Condition::all(),
    };
    crate::db::delete_in_batches(database.write(), LogRow::TABLE, &["id"], expired).await
}
