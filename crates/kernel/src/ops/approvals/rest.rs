//! REST endpoints and MCP tools of approval requests: list, read, approve, reject.

use super::*;

/// Which approval requests.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ApprovalsQuery {
    /// Only `pending`, `approved`, `rejected`, `expired` or `used` requests.
    status: Option<String>,
}

/// Why a request is rejected.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct RejectRequest {
    /// 1 to 500 characters, shown to the agent.
    pub reason: String,
}

#[derive(Clone)]
pub(crate) struct ApprovalsState {
    pub outbox: Outbox,
    /// The permission registry (which permissions are scoped); `None` before `start` — every permission is then
    /// treated as scoped (stricter).
    pub permissions: Option<crate::access::PermissionCatalog>,
    /// The object registry: who names the record IDs a request's details hold (`None`: IDs shown bare).
    pub resources: Option<crate::resource::directory::ResourceDirectory>,
}

/// List approval requests.
///
/// Any signed-in user: the requests of your own agents, and those you may decide (a person holding
/// one of the command's permissions). Newest first unless `order=asc`; paged with `limit` /
/// `cursor`. The rows read per request are bounded: a page may hold fewer than `limit` items (even
/// none) while `pagination.next_cursor` is set — keep following it until it is `null`. With
/// `count=true`, `total` is left out when the list is too long to count in one request. Items leave
/// `details` out (`null`): read one request with `GET /approvals/{id}`.
#[utoipa::path(
    get,
    path = "/approvals",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_approvals",
    security(("bearer" = [])),
    params(ApprovalsQuery, crate::pagination::PageQuery),
    responses(
        (status = 200, description = "One page of requests, newest first.", body = crate::pagination::Page<ApprovalView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "`status` or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_approvals(
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ApprovalsQuery>,
    Query(page): Query<crate::pagination::PageQuery>,
) -> Result<crate::pagination::Page<ApprovalView>, Error> {
    let page = crate::pagination::PageRequest::try_from(page);
    page_for(&tenant, &principal, query.status.as_deref(), page).await
}

/// Get an approval request.
///
/// Your own agent's request, or one you may decide. `details` (every field of the command) is shown to the
/// credential that asked (or its owner in a session) and to people who may decide it, reaching at least as far as
/// the agent; `null` for others.
#[utoipa::path(
    get,
    path = "/approvals/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_approval",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The request.", body = Data<ApprovalView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No such request for you; code `kernel.approval_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_approval(
    State(state): State<Arc<ApprovalsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ApprovalView>, Error> {
    let approval = view_for(&state, &tenant, &principal, id).await?.ok_or_else(|| not_found(id))?;
    Ok(Data { data: approval })
}

/// Approve an agent's command.
///
/// A person holding every one of the command's permissions the agent holds, at least as widely as the agent that
/// asked, signed in recently (step-up): the agent itself is never asked to confirm, so the approval is where a person does.
/// The agent may then send the command again, once, before `expires_at`, while you could still approve it (your account
/// active, with the permissions above). While the tenant is read-only, only a command whose
/// endpoint or tool works in that state can be approved. Emits `kernel.approval_decided`.
#[utoipa::path(
    post,
    path = "/approvals/{id}/approve",
    extensions(("x-permissions" = json!([])), ("x-session-only" = json!(true))),
    operation_id = "approve_request",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "Approved.", body = Data<ApprovalView>),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Not a person signed in with a session (an API key, an agent or an automation rule; code `kernel.approval_session_required`), none of its permissions (code `kernel.approval_forbidden`), or you lack one the agent holds or hold it over a narrower part of the organization than the agent that asked (code `kernel.approval_out_of_scope`). Or the tenant is read-only and the command does not run then (code `tenant_read_only`): the request keeps waiting, approve it once the tenant can be written again.", body = Problem),
        (status = 404, description = "No such request for you; code `kernel.approval_not_found`.", body = Problem),
        (status = 409, description = "Not pending (decided or expired); code `kernel.approval_decided`.", body = Problem),
    )
)]
pub(super) async fn approve_request(
    State(state): State<Arc<ApprovalsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ApprovalView>, Error> {
    Ok(Data { data: approve(&state, &tenant, &principal, id).await? })
}

/// Reject an agent's command.
///
/// A person holding every one of the command's permissions the agent holds, at least as widely as the agent that
/// asked; `reason` is shown to the agent. Works while the tenant is read-only. Emits `kernel.approval_decided`.
#[utoipa::path(
    post,
    path = "/approvals/{id}/reject",
    extensions(("x-permissions" = json!([])), ("x-session-only" = json!(true))),
    operation_id = "reject_request",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the request.")),
    request_body = RejectRequest,
    responses(
        (status = 200, description = "Rejected.", body = Data<ApprovalView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Not a person signed in with a session (code `kernel.approval_session_required`), none of its permissions (code `kernel.approval_forbidden`), or you lack one the agent holds or hold it over a narrower part of the organization than the agent that asked (code `kernel.approval_out_of_scope`).", body = Problem),
        (status = 404, description = "No such request for you; code `kernel.approval_not_found`.", body = Problem),
        (status = 409, description = "Not pending; code `kernel.approval_decided`.", body = Problem),
        (status = 422, description = "`reason` is empty or too long; see `errors`.", body = Problem),
    )
)]
pub(super) async fn reject_request(
    State(state): State<Arc<ApprovalsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RejectRequest>,
) -> Result<Data<ApprovalView>, Error> {
    Ok(Data { data: reject(&state, &tenant, &principal, id, Some(input.reason.as_str())).await? })
}

/// Which approval requests to list.
#[derive(Debug, Default, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListApprovalsInput {
    /// Only `pending`, `approved`, `rejected`, `expired` or `used` requests.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which approval request to read.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetApprovalInput {
    /// Id of the request.
    id: Uuid,
}

/// A decision on an approval request.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecideApprovalInput {
    /// Id of the request.
    id: Uuid,
    /// `reject`; `approve` is refused, the person approves outside MCP.
    #[schema(example = "reject")]
    decision: String,
    /// Required to reject (1 to 500 characters, shown to the agent).
    reason: Option<String>,
}

pub(crate) fn tools(state: ApprovalsState) -> Vec<crate::mcp::Tool> {
    use crate::mcp::Tool;
    let state = Arc::new(state);
    let reading = state.clone();
    vec![
        Tool::new(
            "list_approvals",
            "List approval requests: those of your own AI agents and MCP calls, and those you may decide. An \
             agent sees here whether a person approved its command yet. Items leave `details` out: \
             read one with `get_approval`. A page may hold fewer items than `limit`, even none, and \
             still have `pagination.next_cursor`: keep following it until it is null.",
            |tenant: TenantContext, principal: Principal, input: ListApprovalsInput| async move {
                // Cùng kiểu tham số trang và cùng hàm với REST.
                let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                    .with_count(input.count.unwrap_or(false))
                    .page();
                page_for(&tenant, &principal, input.status.as_deref(), page).await
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_approval",
            "Read one approval request with `details`: every field of the command the AI agent \
             asked to run (secrets masked), shown to the agent's credential and to people who may \
             decide it.",
            move |tenant: TenantContext, principal: Principal, input: GetApprovalInput| {
                let state = reading.clone();
                async move {
                    // Cùng hàm với REST `GET /approvals/{id}`.
                    view_for(&state, &tenant, &principal, input.id)
                        .await?
                        .ok_or_else(|| not_found(input.id))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "decide_approval",
            "Reject a command an AI agent asked to run. Only a person signed in with a \
             session, holding the command's permissions at least as widely as the agent, decides: \
             API keys and OAuth clients do not get this tool. `approve` is always refused here \
             (`kernel.approval_outside_mcp`): the person approves in the app, outside MCP.",
            move |tenant: TenantContext, principal: Principal, input: DecideApprovalInput| {
                let state = state.clone();
                async move {
                    // Cùng hàm với REST `POST /approvals/{id}/approve` | `/reject`.
                    match input.decision.as_str() {
                        "approve" => approve(&state, &tenant, &principal, input.id).await,
                        "reject" => {
                            reject(&state, &tenant, &principal, input.id, input.reason.as_deref())
                                .await
                        }
                        _ => Err(Error::validation(vec![FieldError::new(
                            "decision",
                            "invalid",
                            "must be `approve` or `reject`",
                        )])),
                    }
                }
            },
        )
        .for_any_signed_in()
        // Service luôn từ chối API key và client OAuth (`decides_at_all`): không mời một lời gọi chắc chắn hỏng.
        .not_for_api_keys()
        // Như route: từ chối được cả khi khách chỉ đọc.
        .allowed_while_read_only(),
    ]
}

pub(crate) fn routes(state: ApprovalsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_approvals))
        .routes(routes!(get_approval))
        .with_state(Arc::new(state))
}

/// The routes that decide a request. They run while the tenant is read-only: what may be decided then is checked in
/// the service ([`decide`](super::decide)), for REST and MCP alike.
pub(crate) fn decisions(state: ApprovalsState) -> crate::http::Routes {
    let router = OpenApiRouter::new()
        .routes(routes!(approve_request))
        .routes(routes!(reject_request))
        .with_state(Arc::new(state));
    crate::http::Routes::from_router(router).allowed_while_read_only()
}
