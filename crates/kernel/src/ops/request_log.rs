//! Per-tenant request log (step 52 item 1): a technical desk for developers and operators to see who
//! (a person, an API key, an agent) called what, and with what result.
//!
//! - Table `kernel_request_log`, tenant level. Each row: time, user, API key, `actor_kind`, method, **route
//!   template** (`/api/v1/content/entries/{id}`, with no real ID), status, error `code`, processing time,
//!   `Idempotency-Key`, `approval_id`, `request_id`, `trace_id`. It stores no request body, authentication
//!   header or query string (they may contain personal data).
//! - MCP commands: one row per tool call, path `mcp:<tool name>`, method `MCP`, with no parameters logged. The
//!   enclosing `POST /mcp` request is not logged separately (the tool's row is enough).
//! - Only authenticated requests are logged: public requests (storefront pages) are not the technical desk's
//!   business, and logging them would make the table grow with page views.
//! - Writing is **asynchronous**: the HTTP layer pushes rows into a bounded in-memory queue ([`QUEUE`] rows),
//!   and a background task gathers and writes them in batches. When the queue is full the row is dropped
//!   (counted by `kernel_request_log_dropped_total`) rather than slowing the request. When the server stops,
//!   rows still in the queue may be lost; this is a log, not business data.
//! - Successful reads (`GET`, `HEAD`, `OPTIONS`) follow `AUTOXIDE_REQUEST_LOG_READS`: by default (`auto`) they are not
//!   logged for a tenant whose database is SQLite, where every row waits for the one writer; writes, errors and
//!   MCP tool calls are always logged.
//! - Retention `AUTOXIDE_REQUEST_LOG_DAYS` (default 14, `0` turns it off): each row carries `expires_at`; the
//!   writer task deletes the expired rows of every database at startup and then every hour, whether or not the
//!   database receives new rows. With `0` nothing is logged, and the rows logged before are deleted once at startup.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use crate::http::Validate;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{ActorKind, Permission, Principal};
use crate::config::RequestLogReads;
use crate::db::{Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::mcp::Tool;
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::Problem;
use crate::tenancy::{DatabaseRegistry, TenantContext, TenantId};

/// Reading the technical desk: the request log, events by record.
pub const DEVTOOLS_READ: Permission = Permission::new(
    "kernel.devtools.read",
    "See the developer tools of the tenant: the log of API and MCP calls, the events of a record.",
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
    /// Access kept from the tenant (step 54): not logged.
    concealed: bool,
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
            // "Xem như" (bước 54 P13): người dùng của dòng nhật ký là người xem (người thật).
            caller.user_id = Some(principal.viewer().unwrap_or_else(|| principal.user_id()));
            caller.tenant_of_user = Some(principal.tenant_id());
            // Credential uỷ quyền (API key hay grant OAuth; loại người gọi phân biệt).
            caller.api_key_id = principal.credential_id();
            caller.actor_kind = Some(principal.actor_kind());
            caller.concealed = principal.is_concealed();
        }
    }

    /// Records the request's tenant.
    pub(crate) fn note_tenant(&self, tenant: &TenantContext) {
        if let Ok(mut caller) = self.0.lock() {
            caller.tenant = Some(tenant.clone());
        }
    }
}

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

/// Queue that writes the log; cheap to clone (only increments the channel's reference count).
#[derive(Clone)]
pub struct RequestLog {
    sender: mpsc::Sender<Entry>,
    reads: RequestLogReads,
    /// Backend of the main database: decides `auto` for a row whose tenant is not known in full.
    main_backend: crate::config::DatabaseBackend,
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
        Some(RequestLog { sender, reads, main_backend })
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
    /// read is skipped when [`RequestLogReads`] says so.
    pub(crate) fn record(&self, slot: &CallerSlot, finished: Finished) {
        let read = matches!(finished.method.as_str(), "GET" | "HEAD" | "OPTIONS");
        let Some(entry) = slot.0.lock().ok().and_then(|caller| {
            if caller.concealed
                || (read && finished.status < 400 && !self.keeps_reads(caller.tenant.as_ref()))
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
            })
        }) else {
            return;
        };
        if self.sender.try_send(entry).is_err() {
            metrics::counter!("kernel_request_log_dropped_total").increment(1);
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
    // tenant-scope: hạn lưu như nhau cho mọi khách; một câu xoá dọn mọi khách trên database này.
    let every = crate::db::AllTenants::counted(
        database,
        "kernel",
        "request log retention: expired rows of every tenant on this database",
    );
    let write = every.begin_write().await?;
    let delete = write.delete::<LogRow>();
    let delete = match before {
        Some(before) => delete.filter(LogRow::EXPIRES_AT.lt(before)),
        None => delete,
    };
    let deleted = delete.exec().await?;
    write.commit().await?;
    Ok(deleted)
}

// --- Đọc ------------------------------------------------------------------------------------

/// One call in the log of the tenant.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LoggedRequest {
    pub id: Uuid,
    pub at: Timestamp,
    /// `user`, `agent`, `service`, `system`, `support`, `app` or `scim`.
    #[schema(example = "agent")]
    pub actor_kind: String,
    pub user_id: Option<Uuid>,
    /// The API key used, when the call came with one.
    pub api_key_id: Option<Uuid>,
    /// HTTP method, or `MCP` for a tool call.
    #[schema(example = "POST")]
    pub method: String,
    /// The route template (no real ids), e.g. `/api/v1/content/entries/{id}`, or
    /// `mcp:<tool>` for a tool call, e.g. `mcp:content.publish_entry`.
    #[schema(example = "/api/v1/content/entries/{id}")]
    pub path: String,
    /// HTTP status; for a tool call `200`, or `400` when the tool returned an error.
    pub status: u16,
    /// The error `code`, when the call failed.
    pub code: Option<String>,
    pub duration_ms: i64,
    pub idempotency_key: Option<String>,
    /// The approval request the call created (`202`) or used (`Autoxide-Approval`).
    pub approval_id: Option<Uuid>,
    /// `x-request-id` of the call.
    pub request_id: Option<String>,
    /// OpenTelemetry trace id, when traces are exported.
    pub trace_id: Option<String>,
}

impl From<LogRow> for LoggedRequest {
    fn from(row: LogRow) -> Self {
        LoggedRequest {
            id: row.id,
            at: row.at,
            actor_kind: row.actor_kind,
            user_id: row.user_id,
            api_key_id: row.api_key_id,
            method: row.method,
            path: row.path,
            status: <u16 as TryFrom<i32>>::try_from(row.status).unwrap_or_default(),
            code: row.code,
            duration_ms: row.duration_ms,
            idempotency_key: row.idempotency_key,
            approval_id: row.approval_id,
            request_id: row.request_id,
            trace_id: row.trace_id,
        }
    }
}

/// Which calls to list.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RequestFilter {
    /// Only calls of these kinds of actor, comma-separated, e.g. `agent,service`.
    #[param(example = "agent")]
    pub actor_kind: Option<String>,
    /// Only calls made with this API key.
    pub api_key_id: Option<Uuid>,
    /// Only calls to exactly this route template or tool, e.g. `mcp:content.publish_entry`.
    pub path: Option<String>,
    /// Only calls that ended with this HTTP status.
    pub status: Option<u16>,
    /// Only calls whose HTTP status is in this class: `2xx`, `3xx`, `4xx` or `5xx` (e.g. `5xx` for
    /// server errors).
    #[param(example = "5xx")]
    pub status_class: Option<String>,
    /// Only calls at or after this time (RFC 3339).
    pub from: Option<Timestamp>,
    /// Only calls before this time (RFC 3339).
    pub to: Option<Timestamp>,
}

/// List by filter, newest first (or by `order`).
pub(crate) async fn list(
    tenant: &TenantContext,
    filter: &RequestFilter,
    page: &PageRequest,
) -> Result<Page<LoggedRequest>, Error> {
    let read = tenant.db().read();
    let mut select = read.find::<LogRow>();
    if let Some(kinds) = filter.actor_kind.as_deref().filter(|kinds| !kinds.is_empty()) {
        let mut parsed = Vec::new();
        for raw in kinds.split(',') {
            match ActorKind::parse(raw.trim()) {
                Some(kind) => parsed.push(kind.as_str()),
                None => {
                    return Err(Error::validation(vec![FieldError::new(
                        "actor_kind",
                        "invalid",
                        "must be `user`, `agent`, `service`, `system`, `support`, `app` or `scim`, comma-separated",
                    )]));
                }
            }
        }
        select = select.filter(LogRow::ACTOR_KIND.is_in(parsed.into_iter().map(str::to_owned)));
    }
    if let Some(key) = filter.api_key_id {
        select = select.filter(LogRow::API_KEY_ID.eq(Some(key)));
    }
    if let Some(path) = &filter.path {
        select = select.filter(LogRow::PATH.eq(path.clone()));
    }
    if let Some(status) = filter.status {
        select = select.filter(LogRow::STATUS.eq(i32::from(status)));
    }
    if let Some(class) = filter.status_class.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        let hundreds = match class {
            "2xx" => 200,
            "3xx" => 300,
            "4xx" => 400,
            "5xx" => 500,
            _ => {
                return Err(Error::validation(vec![FieldError::new(
                    "status_class",
                    "invalid",
                    "must be `2xx`, `3xx`, `4xx` or `5xx`",
                )]));
            }
        };
        select =
            select.filter(LogRow::STATUS.gte(hundreds)).filter(LogRow::STATUS.lte(hundreds + 99));
    }
    if let Some(from) = filter.from {
        select = select.filter(LogRow::AT.gte(from));
    }
    if let Some(to) = filter.to {
        select = select.filter(LogRow::AT.lt(to));
    }
    let rows = select.page(LogRow::ID, page).await?;
    Ok(rows.map(LoggedRequest::from))
}

/// List the calls made in this tenant.
///
/// Requires `kernel.devtools.read`. Signed-in REST calls and MCP tool calls (path `mcp:<tool>`),
/// newest first, kept `AUTOXIDE_REQUEST_LOG_DAYS` days (14 by default). Paths are route templates
/// without real ids; bodies, tokens and query strings are never logged. Calls are written a
/// moment after they finish.
#[utoipa::path(
    get,
    path = "/devtools/requests",
    extensions(("x-permissions" = json!(["kernel.devtools.read"]))),
    operation_id = "list_logged_requests",
    security(("bearer" = [])),
    params(PageQuery, RequestFilter),
    responses(
        (status = 200, description = "A page of calls.", body = Page<LoggedRequest>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `kernel.devtools.read`.", body = Problem),
        (status = 422, description = "A filter or the page parameters are invalid; see `errors`.", body = Problem),
    )
)]
async fn list_requests(
    State(_state): State<Arc<DevtoolsState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
    Query(filter): Query<RequestFilter>,
) -> Result<Page<LoggedRequest>, Error> {
    principal.require(&DEVTOOLS_READ)?;
    list(&tenant, &filter, &PageRequest::try_from(page)?).await
}

#[derive(Clone, Default)]
pub(crate) struct DevtoolsState;

pub(crate) fn routes() -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(list_requests)).with_state(Arc::new(DevtoolsState))
}

/// Which calls to list (the same filters as the REST endpoint).
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestLogInput {
    /// Kinds of actor, comma-separated, e.g. `agent`.
    actor_kind: Option<String>,
    /// Only calls made with this API key.
    api_key_id: Option<Uuid>,
    /// Exactly this route template or `mcp:<tool>`.
    path: Option<String>,
    /// Only calls that ended with this HTTP status.
    status: Option<u16>,
    /// Only calls whose status is in this class: `2xx`, `3xx`, `4xx` or `5xx`.
    status_class: Option<String>,
    /// At or after this time (RFC 3339).
    from: Option<Timestamp>,
    /// Before this time (RFC 3339).
    to: Option<Timestamp>,
    /// 1 to 200; 50 by default.
    limit: Option<u32>,
    /// `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching calls) on the first page.
    count: Option<bool>,
}

pub(crate) fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "request_log",
            "List the recent API and MCP calls made in this tenant (who, which route or tool, \
             status, error code), newest first. Filter by `actor_kind` (e.g. `agent`), \
             `api_key_id`, exact `path` (e.g. `mcp:content.publish_entry`), `status` or \
             `status_class` (e.g. `5xx`).",
            |tenant: TenantContext, principal: Principal, input: RequestLogInput| async move {
                principal.require(&DEVTOOLS_READ)?;
                let filter = RequestFilter {
                    actor_kind: input.actor_kind,
                    api_key_id: input.api_key_id,
                    path: input.path,
                    status: input.status,
                    status_class: input.status_class,
                    from: input.from,
                    to: input.to,
                };
                let page = PageRequest::try_from(
                    PageQuery::new(input.limit.map(|limit| limit.to_string()), input.cursor, None)
                        .with_count(input.count.unwrap_or(false)),
                )?;
                list(&tenant, &filter, &page).await
            },
        )
        .requires(DEVTOOLS_READ)
        .read_only(),
    ]
}

// --- Migration ------------------------------------------------------------------------------

/// Table `kernel_request_log`.
pub(crate) struct CreateRequestLog;

const TABLE: &str = "kernel_request_log";

impl crate::migration::Migration for CreateRequestLog {
    fn name(&self) -> &'static str {
        "m0031_create_request_log"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::string_len("actor_kind", 16))
                .column(schema::uuid_null("user_id"))
                .column(schema::uuid_null("api_key_id"))
                .column(schema::string_len("method", 8))
                .column(schema::string_len("path", 300))
                .column(schema::integer("status"))
                .column(schema::string_len_null("code", 200))
                .column(schema::big_integer("duration_ms"))
                .column(schema::string_len_null("idempotency_key", 255))
                .column(schema::uuid_null("approval_id"))
                .column(schema::string_len_null("request_id", 128))
                .column(schema::string_len_null("trace_id", 32)),
        );
        for (name, columns) in [
            ("kernel_request_log_tenant_idx", vec!["tenant_id", "id"]),
            ("kernel_request_log_actor_idx", vec!["tenant_id", "actor_kind", "id"]),
            ("kernel_request_log_key_idx", vec!["tenant_id", "api_key_id", "id"]),
            ("kernel_request_log_expires_sweep_idx", vec!["expires_at"]),
        ] {
            plan.create_index((Index::new(name)).on(TABLE, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;
    use std::time::Instant;

    fn entry(tenant: &TenantContext) -> Entry {
        Entry {
            tenant: Some(tenant.clone()),
            tenant_id: tenant.id(),
            at: Timestamp::now(),
            actor_kind: ActorKind::Agent,
            user_id: Uuid::now_v7(),
            api_key_id: None,
            method: "GET".to_owned(),
            path: "/api/v1/me/flags".to_owned(),
            status: 200,
            code: None,
            duration: StdDuration::from_millis(3),
            idempotency_key: None,
            approval_id: None,
            request_id: None,
            trace_id: None,
        }
    }

    #[tokio::test]
    async fn request_log_het_han_bi_xoa() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrations = vec![
                Box::new(crate::tenancy::schema::CreateTenancy)
                    as Box<dyn crate::migration::Migration>,
                Box::new(CreateRequestLog),
            ];
            Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            let tenant = TenantContext::default_on(database);
            // Một dòng đã quá hạn (hạn lưu âm), một dòng còn hạn.
            write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(-24)).await.unwrap();
            write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(24 * 14))
                .await
                .unwrap();
            assert_eq!(prune(tenant.database(), Some(Timestamp::now())).await.unwrap(), 1);
            let left = tenant.db().read().find::<LogRow>().count().await.unwrap();
            assert_eq!(left, 1);
        })
        .await
        .unwrap();
    }

    // Database có bảng nhật ký request.
    async fn log_database(test: &TestDatabase) -> Database {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        let migrations = vec![
            Box::new(crate::tenancy::schema::CreateTenancy) as Box<dyn crate::migration::Migration>,
            Box::new(CreateRequestLog),
        ];
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        database
    }

    async fn rows(tenant: &TenantContext) -> i64 {
        tenant.db().read_latest().find::<LogRow>().count().await.unwrap()
    }

    // Database không nhận dòng mới vẫn được dọn: lượt dọn chạy lúc khởi động (rồi mỗi giờ), không chờ lần ghi kế.
    #[tokio::test]
    async fn don_luc_khoi_dong_ca_database_khong_ghi_them() {
        TestDatabase::run(async |test| {
            let database = log_database(test).await;
            let tenant = TenantContext::default_on(database.clone());
            write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(-24)).await.unwrap();
            write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(24)).await.unwrap();
            let (sender, receiver) = mpsc::channel(10);
            let writer = tokio::spawn(write_loop(
                DatabaseRegistry::single(database),
                receiver,
                SignedDuration::from_hours(24),
            ));
            let deadline = Instant::now() + StdDuration::from_secs(10);
            while rows(&tenant).await != 1 {
                assert!(Instant::now() < deadline, "the expired row was not deleted");
                tokio::time::sleep(StdDuration::from_millis(20)).await;
            }
            drop(sender);
            writer.await.unwrap();
            assert_eq!(rows(&tenant).await, 1, "the row still in its retention is kept");
        })
        .await
        .unwrap();
    }

    // `AUTOXIDE_REQUEST_LOG_DAYS=0` (tài liệu: tắt nhật ký): không ghi gì, và dòng đã ghi trước đó — kể cả còn hạn —
    // bị xoá một lần lúc khởi động.
    #[tokio::test]
    async fn tat_nhat_ky_thi_xoa_het_luc_khoi_dong() {
        TestDatabase::run(async |test| {
            let database = log_database(test).await;
            let tenant = TenantContext::default_on(database.clone());
            write(
                &tenant,
                vec![entry(&tenant), entry(&tenant)],
                SignedDuration::from_hours(24 * 14),
            )
            .await
            .unwrap();
            let log =
                RequestLog::start(DatabaseRegistry::single(database), 0, RequestLogReads::All);
            assert!(log.is_none(), "nothing is logged");
            let deadline = Instant::now() + StdDuration::from_secs(10);
            while rows(&tenant).await != 0 {
                assert!(Instant::now() < deadline, "the rows logged before were not deleted");
                tokio::time::sleep(StdDuration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    // Ba khách trên cùng một database: một lần dọn là một câu xoá (trước đây mỗi khách một câu quét mọi khách).
    #[tokio::test]
    async fn don_mot_cau_moi_database_khong_theo_tung_khach() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let mut database = Database::connect(&config.database).await.unwrap();
            let migrations = vec![
                Box::new(crate::tenancy::schema::CreateTenancy)
                    as Box<dyn crate::migration::Migration>,
                Box::new(CreateRequestLog),
            ];
            Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            let deletes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = deletes.clone();
            database.observe_statements(Arc::new(move |sql: &str| {
                if sql.contains("DELETE") && sql.contains(TABLE) {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
            let (sender, receiver) = mpsc::channel(10);
            for slug in ["a", "b", "c"] {
                let tenant = TenantContext::new(
                    TenantId::from_uuid(Uuid::now_v7()),
                    slug,
                    slug,
                    crate::tenancy::TenantStatus::Active,
                    crate::tenancy::MAIN_PLACEMENT,
                    database.clone(),
                );
                sender.send(entry(&tenant)).await.unwrap();
            }
            drop(sender);
            write_loop(
                DatabaseRegistry::single(database.clone()),
                receiver,
                SignedDuration::from_hours(24),
            )
            .await;
            assert_eq!(deletes.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await
        .unwrap();
    }
}
