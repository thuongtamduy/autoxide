//! Reading the request log: `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log`, one service.

use std::sync::Arc;

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{DEVTOOLS_READ, LogRow};
use crate::access::{ActorKind, Principal};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::http::Validate;
use crate::mcp::Tool;
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::Problem;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// One call in the log of the tenant.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LoggedRequest {
    pub id: Uuid,
    pub at: Timestamp,
    /// `user`, `agent`, `service`, `system`, `support`, `app` or `scim`.
    #[schema(example = "agent")]
    pub actor_kind: String,
    pub user_id: Option<Uuid>,
    /// The API key used, when the call came with one; for an OAuth client, its grant.
    pub api_key_id: Option<Uuid>,
    /// HTTP method, or `MCP` for a tool call.
    #[schema(example = "POST")]
    pub method: String,
    /// The route template (no real ids), e.g. `/api/v1/auth/users/{id}`, or
    /// `mcp:<tool>` for a tool call, e.g. `mcp:notes.create_note`.
    #[schema(example = "/api/v1/auth/users/{id}")]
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
    /// How the caller entered the tenant: `direct`, `delegation` (acting for another user) or `support` (platform
    /// staff under a support grant). An OAuth client is `direct`; its grant is in `api_key_id`.
    #[schema(example = "support")]
    pub access: String,
    /// The delegation or support grant the caller entered through; filter by it to see every call made under
    /// one grant.
    pub access_id: Option<Uuid>,
    /// The "view as" session the call was made in (`user_id` is then the person viewing); filter by it to see
    /// every call of one session.
    pub view_session_id: Option<Uuid>,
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
            access: row.access,
            access_id: row.access_id,
            view_session_id: row.view_session_id,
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
    /// Only calls made under this delegation or support grant.
    pub access_id: Option<Uuid>,
    /// Only calls made in this "view as" session.
    pub view_session_id: Option<Uuid>,
    /// Only calls to exactly this route template or tool, e.g. `mcp:notes.create_note`.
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

/// The calls of `tenant` by filter, newest first (or by `order`); needs `kernel.devtools.read`. `page` is the paging
/// request as the caller sent it: its problems and those of the filters are reported together, once. REST and the MCP
/// tool share it.
pub(crate) async fn list(
    tenant: &TenantContext,
    principal: &Principal,
    filter: &RequestFilter,
    page: Result<PageRequest, Error>,
) -> Result<Page<LoggedRequest>, Error> {
    principal.require(&DEVTOOLS_READ)?;
    let mut problems = Vec::new();
    let mut kinds = Vec::new();
    if let Some(raw) = filter.actor_kind.as_deref().filter(|kinds| !kinds.is_empty()) {
        match raw.split(',').map(|kind| ActorKind::parse(kind.trim())).collect::<Option<Vec<_>>>() {
            Some(parsed) => kinds = parsed,
            None => problems.push(FieldError::new(
                "actor_kind",
                "invalid",
                "must be `user`, `agent`, `service`, `system`, `support`, `app` or `scim`, comma-separated",
            )),
        }
    }
    let class = filter.status_class.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let hundreds = match class {
        None => None,
        Some("2xx") => Some(200),
        Some("3xx") => Some(300),
        Some("4xx") => Some(400),
        Some("5xx") => Some(500),
        Some(_) => {
            problems.push(FieldError::new(
                "status_class",
                "invalid",
                "must be `2xx`, `3xx`, `4xx` or `5xx`",
            ));
            None
        }
    };
    let page = crate::pagination::with_filter_problems(problems, page)?;
    let read = tenant.db().read();
    let mut select = read.find::<LogRow>();
    if !kinds.is_empty() {
        select = select.filter(
            LogRow::ACTOR_KIND.is_in(kinds.into_iter().map(|kind| kind.as_str().to_owned())),
        );
    }
    if let Some(key) = filter.api_key_id {
        select = select.filter(LogRow::API_KEY_ID.eq(Some(key)));
    }
    if let Some(access) = filter.access_id {
        select = select.filter(LogRow::ACCESS_ID.eq(Some(access)));
    }
    if let Some(session) = filter.view_session_id {
        select = select.filter(LogRow::VIEW_SESSION_ID.eq(Some(session)));
    }
    if let Some(path) = &filter.path {
        select = select.filter(LogRow::PATH.eq(path.clone()));
    }
    if let Some(status) = filter.status {
        select = select.filter(LogRow::STATUS.eq(i32::from(status)));
    }
    if let Some(hundreds) = hundreds {
        select =
            select.filter(LogRow::STATUS.gte(hundreds)).filter(LogRow::STATUS.lte(hundreds + 99));
    }
    if let Some(from) = filter.from {
        select = select.filter(LogRow::AT.gte(from));
    }
    if let Some(to) = filter.to {
        select = select.filter(LogRow::AT.lt(to));
    }
    let rows = select.page(LogRow::ID, &page).await?;
    Ok(rows.map(LoggedRequest::from))
}

/// List the calls made in this tenant.
///
/// Requires `kernel.devtools.read`. Signed-in REST calls and MCP tool calls (path `mcp:<tool>`),
/// newest first, kept `AUTOXIDE_REQUEST_LOG_DAYS` days (14 by default). `access_id` lists every
/// call made under one support grant or delegation, `view_session_id` every call of one "view as"
/// session. Paths are route templates without real ids; bodies, tokens and query strings are
/// never logged. Calls are written a moment after they finish.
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
// permission-first: trang chuyển nguyên dạng `Result` vào service; service kiểm quyền trước rồi mới đọc nó.
async fn list_requests(
    State(_state): State<Arc<DevtoolsState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
    Query(filter): Query<RequestFilter>,
) -> Result<Page<LoggedRequest>, Error> {
    list(&tenant, &principal, &filter, PageRequest::try_from(page)).await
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
    /// Only calls made under this delegation or support grant.
    access_id: Option<Uuid>,
    /// Only calls made in this "view as" session.
    view_session_id: Option<Uuid>,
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
             `api_key_id`, `access_id` (a support grant or delegation), `view_session_id` (a \
             \"view as\" session), exact `path` (e.g. `mcp:notes.create_note`), `status` or \
             `status_class` (e.g. `5xx`).",
            |tenant: TenantContext, principal: Principal, input: RequestLogInput| async move {
                // Cùng hàm (kiểm quyền, kiểm bộ lọc, trang) với REST `GET /devtools/requests`.
                let filter = RequestFilter {
                    actor_kind: input.actor_kind,
                    api_key_id: input.api_key_id,
                    access_id: input.access_id,
                    view_session_id: input.view_session_id,
                    path: input.path,
                    status: input.status,
                    status_class: input.status_class,
                    from: input.from,
                    to: input.to,
                };
                let page = PageRequest::try_from(
                    PageQuery::new(input.limit.map(|limit| limit.to_string()), input.cursor, None)
                        .with_count(input.count.unwrap_or(false)),
                );
                list(&tenant, &principal, &filter, page).await
            },
        )
        .requires(DEVTOOLS_READ)
        .read_only(),
    ]
}
