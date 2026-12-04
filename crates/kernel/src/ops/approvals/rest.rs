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
}

/// List approval requests.
///
/// Any signed-in user: the requests of your own agents, and those you may decide (a person holding
/// one of the command's permissions). Newest first unless `order=asc`; paged with `limit` /
/// `cursor`. The rows read per request are bounded: a page may hold fewer than `limit` items (even
/// none) while `pagination.next_cursor` is set — keep following it until it is `null`. With
/// `count=true`, `total` is left out when the list is too long to count in one request.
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
/// Your own agent's request, or one you may decide.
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
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ApprovalView>, Error> {
    let approval = find_view(&tenant, id).await?;
    if !may_see(&principal, &approval) {
        return Err(not_found(id));
    }
    Ok(Data { data: approval })
}

pub(super) async fn decide(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    status: &str,
    reason: Option<String>,
) -> Result<ApprovalView, Error> {
    // API key, client OAuth hay agent không bao giờ duyệt: từ chối trước khi tìm bản ghi, để câu trả lời không
    // phụ thuộc `id` (không dò được yêu cầu nào tồn tại) và khớp tài liệu (operation chỉ khai `bearer`).
    if !decides_at_all(principal) {
        return Err(Error::forbidden(
            "kernel.approval_session_required",
            "Only a person signed in with a session decides an approval request, not an API key or an agent.",
        ));
    }
    let approval = find_view(tenant, id).await?;
    if !may_see(principal, &approval) {
        return Err(not_found(id));
    }
    if approval.kind.is_some() && approval.requested_by == principal.user_id() {
        return Err(Error::forbidden(
            "kernel.approval_self",
            "You asked for this yourself: another person holding {permissions} decides.",
        )
        .with_param("permissions", approval.permissions.join(", ")));
    }
    // Yêu cầu do module tạo (lệnh hai người, kích hoạt role, nhân sự nền tảng xin vào) do người của chính khách quyết,
    // vào trực tiếp: nhân sự nền tảng vào bằng lần cấp hỗ trợ hay người khách cha vào bằng uỷ quyền không làm "người
    // thứ hai" cho nhân viên của khách.
    if approval.kind.is_some()
        && (principal.access() != crate::access::AccessPath::Direct
            || principal.operator_from().is_some())
    {
        return Err(Error::forbidden(
            "kernel.approval_members_only",
            "Only a person of this workspace, signed in to it directly, decides this request.",
        ));
    }
    if !may_decide(principal, &approval) {
        return Err(Error::forbidden(
            "kernel.approval_forbidden",
            "Only a person holding one of the command's permissions decides: {permissions}.",
        )
        .with_param("permissions", approval.permissions.join(", ")));
    }
    let requester = requester_of(tenant, id).await?;
    if !covers_requester(state, tenant, principal, &approval, requester.as_deref()).await? {
        return Err(Error::forbidden(
            "kernel.approval_out_of_scope",
            "The agent asked with {permissions} over a wider part of the organization than you hold it: \
             someone who holds it at least as widely decides.",
        )
        .with_param("permissions", approval.permissions.join(", ")));
    }
    // Yêu cầu do module tạo trao quyền hay cho lệnh rủi ro chạy: người duyệt xác nhận lại danh tính (step-up).
    if approval.kind.is_some()
        && let Some(permission) = approval.permissions.iter().find(|name| principal.allows(name))
    {
        principal.require_fresh_named(permission)?;
    }
    // Lệnh của agent: duyệt là cho lệnh chạy, nên lệnh rủi ro cao (permission `destructive` / `money` hay khách đánh
    // dấu) đòi người duyệt vừa xác nhận lại, như khi tự làm lệnh đó. Rủi ro tính theo MỌI permission của lệnh, không
    // chỉ cái người duyệt giữ; không có danh mục permission thì chọn chặt hơn (đòi). Từ chối không mở gì nên không đòi.
    if approval.kind.is_none() && status == "approved" {
        let risky = |name: &String| match &state.permissions {
            Some(catalog) => {
                catalog.iter().any(|permission| {
                    permission.name() == name.as_str()
                        && matches!(
                            permission.risk(),
                            crate::access::Risk::Destructive | crate::access::Risk::Money
                        )
                }) || principal.step_up().is_some_and(|step_up| step_up.is_marked(name))
            }
            None => true,
        };
        if let Some(name) = approval.permissions.iter().find(|name| risky(name)) {
            principal.require_fresh_named(name)?;
        }
    }
    let reason_text = reason.clone();
    let transaction = tenant.database().begin_write().await?;
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), status)
        .value(Alias::new("decided_by"), principal.user_id())
        .value(Alias::new("decided_at"), now())
        .value(Alias::new("reason"), reason)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(now()))
        .to_owned();
    if transaction.execute(&update).await?.rows_affected() == 0 {
        transaction.rollback().await?;
        return Err(Error::conflict(
            "kernel.approval_decided",
            "Approval request `{id}` is not pending any more (it is `{status}`).",
        )
        .with_param("id", id)
        .with_param("status", approval.status));
    }
    state
        .outbox
        .record(
            &crate::db::Raw::of(&transaction),
            tenant,
            Actor::from(principal),
            Some(format!("kernel.approval:{id}")),
            &ApprovalDecided {
                approval_id: id,
                status: status.to_owned(),
                requested_by: approval.requested_by,
                kind: approval.kind.clone(),
                reference: approval.reference.clone(),
                decided_by: Some(principal.user_id()),
                reason: reason_text,
            },
        )
        .await?;
    transaction.commit().await?;
    find_view(tenant, id).await
}

/// Approve an agent's command.
///
/// A person holding one of the command's permissions, at least as widely as the agent that asked; a command
/// whose permission is `destructive`, `money` or marked by the tenant also needs a recent sign-in (step-up).
/// The agent may then send the command again,
/// once, before `expires_at`. Emits `kernel.approval_decided`.
#[utoipa::path(
    post,
    path = "/approvals/{id}/approve",
    extensions(("x-permissions" = json!([]))),
    operation_id = "approve_request",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "Approved.", body = Data<ApprovalView>),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the command is high-risk and the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Not a person signed in with a session (an API key, an agent or an automation rule; code `kernel.approval_session_required`), none of its permissions (code `kernel.approval_forbidden`), or you hold them over a narrower part of the organization than the agent that asked (code `kernel.approval_out_of_scope`).", body = Problem),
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
    Ok(Data { data: decide(&state, &tenant, &principal, id, "approved", None).await? })
}

/// Reject an agent's command.
///
/// A person holding one of the command's permissions, at least as widely as the agent that asked;
/// `reason` is shown to the agent. Emits
/// `kernel.approval_decided`.
#[utoipa::path(
    post,
    path = "/approvals/{id}/reject",
    extensions(("x-permissions" = json!([]))),
    operation_id = "reject_request",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the request.")),
    request_body = RejectRequest,
    responses(
        (status = 200, description = "Rejected.", body = Data<ApprovalView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Not a person signed in with a session (code `kernel.approval_session_required`), none of its permissions (code `kernel.approval_forbidden`), or you hold them over a narrower part of the organization than the agent that asked (code `kernel.approval_out_of_scope`).", body = Problem),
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
    let reason = input.reason.trim().to_owned();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(Error::validation(vec![FieldError::new(
            "reason",
            "invalid",
            "must be 1 to 500 characters long",
        )]));
    }
    Ok(Data { data: decide(&state, &tenant, &principal, id, "rejected", Some(reason)).await? })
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

/// A decision on an approval request.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecideApprovalInput {
    /// Id of the request.
    id: Uuid,
    /// `approve` or `reject`.
    #[schema(example = "approve")]
    decision: String,
    /// Required to reject (1 to 500 characters, shown to the agent).
    reason: Option<String>,
}

pub(crate) fn tools(state: ApprovalsState) -> Vec<crate::mcp::Tool> {
    use crate::mcp::Tool;
    let state = Arc::new(state);
    vec![
        Tool::new(
            "list_approvals",
            "List approval requests: those of your own AI agents, and those you may decide. An \
             agent sees here whether a person approved its command yet. A page may hold fewer items \
             than `limit`, even none, and still have `pagination.next_cursor`: keep following it \
             until it is null.",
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
            "decide_approval",
            "Approve or reject a command an AI agent asked to run. Only a person holding one of \
             the command's permissions at least as widely as the agent decides; an agent cannot.",
            move |tenant: TenantContext, principal: Principal, input: DecideApprovalInput| {
                let state = state.clone();
                async move {
                    match input.decision.as_str() {
                        "approve" => {
                            decide(&state, &tenant, &principal, input.id, "approved", None).await
                        }
                        "reject" => {
                            let reason = input
                                .reason
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or_default()
                                .to_owned();
                            if reason.is_empty() || reason.chars().count() > 500 {
                                return Err(Error::validation(vec![FieldError::new(
                                    "reason",
                                    "invalid",
                                    "must be 1 to 500 characters long",
                                )]));
                            }
                            decide(&state, &tenant, &principal, input.id, "rejected", Some(reason))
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
        .for_any_signed_in(),
    ]
}

pub(crate) fn routes(state: ApprovalsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_approvals))
        .routes(routes!(get_approval))
        .routes(routes!(approve_request))
        .routes(routes!(reject_request))
        .routes(routes!(super::dual::list_dual_control))
        .routes(routes!(super::dual::set_threshold))
        .with_state(Arc::new(state))
}
