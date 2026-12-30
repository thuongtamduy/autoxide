//! Khách duyệt từng lần khi nhân sự nền tảng xin vào: chế độ của khách, yêu cầu vào.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::permissions::{SUPPORT_ACCESS_READ, SUPPORT_REQUEST};
use crate::support::policy::Policy;
use crate::support::requests::{
    APPROVED, CANCELLED, EXPIRED, NewSupportRequest, PENDING, REJECTED, SupportRequestRow,
};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_support_mode,
        set_support_mode,
        request_support_access,
        list_support_requests,
        get_support_request,
        cancel_support_request
    ]
}

/// How platform staff may enter this tenant's data for support.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SupportModeResponse {
    /// `disabled` (never, except a request of a competent authority), `per_request` (default: only after a
    /// person of this tenant approves each request) or `standing` (whenever the platform grants it, for a
    /// limited time).
    #[schema(example = "per_request")]
    mode: String,
    /// Who set it last; `null` when never set (the default applies).
    updated_by: Option<Uuid>,
    updated_at: Option<Timestamp>,
}

impl From<Policy> for SupportModeResponse {
    fn from(policy: Policy) -> Self {
        SupportModeResponse {
            mode: policy.mode.as_str().to_owned(),
            updated_by: policy.updated_by,
            updated_at: policy.updated_at,
        }
    }
}

/// The new support access mode.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SupportModeRequest {
    /// `disabled`, `per_request` or `standing`.
    #[schema(example = "per_request")]
    mode: String,
}

/// A platform staff request to enter a tenant's data.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SupportRequestResponse {
    id: Uuid,
    /// The tenant asked.
    tenant_id: Uuid,
    /// The staff account that asked.
    staff_user_id: Uuid,
    /// The role of the platform tenant whose permissions they would get.
    role_id: Uuid,
    /// `read` or `write`.
    #[schema(example = "read")]
    scope: String,
    #[schema(example = 2)]
    hours: i32,
    reason: String,
    /// Number of the support ticket.
    ticket_reference: Option<String>,
    /// `pending`, `approved`, `rejected`, `cancelled` or `expired`.
    #[schema(example = "pending")]
    status: String,
    /// The approval request in the tenant (`GET /api/v1/kernel/approvals/{id}` there).
    approval_id: Option<Uuid>,
    /// The person of the tenant who decided.
    decided_by: Option<Uuid>,
    /// Why it was rejected (`approver_out_of_scope`: the person who approved lacked the permission at the
    /// tenant's root; `support_access_disabled`: the tenant turned support access off meanwhile).
    reject_reason: Option<String>,
    /// The grant made when approved.
    grant_id: Option<Uuid>,
    /// Until when it waits for a decision.
    expires_at: Timestamp,
    created_at: Timestamp,
}

impl From<SupportRequestRow> for SupportRequestResponse {
    fn from(row: SupportRequestRow) -> Self {
        // Chưa quét tới: yêu cầu quá hạn vẫn đọc là `expired`.
        let status = if row.status == PENDING && row.expires_at <= Timestamp::now() {
            EXPIRED.to_owned()
        } else {
            row.status
        };
        SupportRequestResponse {
            id: row.id,
            tenant_id: row.target_tenant_id,
            staff_user_id: row.staff_user_id,
            role_id: row.role_id,
            scope: row.scope,
            hours: row.hours,
            reason: row.reason,
            ticket_reference: row.ticket_reference,
            status,
            approval_id: row.approval_id,
            decided_by: row.decided_by,
            reject_reason: row.reject_reason,
            grant_id: row.grant_id,
            expires_at: row.expires_at,
            created_at: row.created_at,
        }
    }
}

/// A new request to enter a tenant's data.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SupportRequestInput {
    /// The tenant to enter.
    tenant_id: Uuid,
    /// A role of the platform tenant: its permissions apply in the tenant, at its root unit.
    role_id: Uuid,
    /// `read` (only permissions that view) or `write` (every permission of the role).
    #[schema(example = "read")]
    scope: String,
    /// How long once approved, 1 to 4 hours.
    #[schema(example = 2)]
    hours: u32,
    /// Why, 10 to 500 characters; the tenant sees it.
    reason: String,
    /// Number of the support ticket, at most 64 characters.
    ticket_reference: Option<String>,
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RequestsQuery {
    /// Only the requests to this tenant.
    tenant_id: Option<Uuid>,
    /// Only the requests with this status: `pending`, `approved`, `rejected`, `cancelled` or `expired`.
    status: Option<String>,
}

/// Show how platform staff may enter this tenant's data.
///
/// Requires `auth.support_access.read`. `per_request` when the tenant never chose.
#[endpoint(
    get,
    path = "/support-access/mode",
    permission = "auth.support_access.read",
    operation_id = "get_support_access_mode",
    responses(
        (status = 200, description = "The mode.", body = Data<SupportModeResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.support_access.read` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
    )
)]
async fn get_support_mode(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<SupportModeResponse>, Error> {
    crate::role::require_whole_tenant(&principal, &SUPPORT_ACCESS_READ)?;
    Ok(Data { data: state.support.policy(&tenant).await?.into() })
}

/// Choose how platform staff may enter this tenant's data.
///
/// Requires `auth.support_access.manage` at the root unit, by a person of this tenant signed in themselves
/// (not platform staff entering it), with a recent sign-in or confirmation (`POST /api/v1/auth/me/reauth`).
/// `disabled` also revokes at once every running `support` grant and cancels the pending requests.
#[endpoint(
    put,
    path = "/support-access/mode",
    permission = "auth.support_access.manage",
    operation_id = "set_support_access_mode",
    request_body = SupportModeRequest,
    responses(
        (status = 200, description = "The mode now in force.", body = Data<SupportModeResponse>),
        (status = 401, description = "Not signed in, or the sign-in is too old for this (`step_up_required`); see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission at the root unit (`permission_denied`, `org_out_of_scope`), or not a person of this tenant signed in themselves (`auth.support_owner_only`).", body = Problem),
        (status = 422, description = "The mode is not one of the three; see `errors`.", body = Problem),
    )
)]
async fn set_support_mode(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SupportModeRequest>,
) -> Result<Data<SupportModeResponse>, Error> {
    let policy = state.support.set_mode(&tenant, &principal, &input.mode).await?;
    Ok(Data { data: policy.into() })
}

/// Ask a tenant to let you into its data for support (platform).
///
/// Requires `auth.support.request`, in the platform tenant. The tenant gets an approval request
/// (`GET /api/v1/kernel/approvals` there); a person with `auth.support_access.approve` at its root decides
/// within 24 hours. Once approved you get a grant for exactly the role, scope and hours asked, and enter
/// with your own credentials and the header `Autoxide-Tenant: <tenant id>`.
#[endpoint(
    post,
    path = "/support-requests",
    permission = "auth.support.request",
    operation_id = "request_support_access",
    request_body = SupportRequestInput,
    responses(
        (status = 201, description = "The request, waiting for the tenant.", body = Data<SupportRequestResponse>, headers(("Location" = String, description = "Address of the request."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), not called in the platform tenant (`auth.support_platform_only`), or the tenant turned support access off (`auth.support_access_disabled`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or more than 4 hours (`auth.support_duration_exceeded`).", body = Problem),
    )
)]
async fn request_support_access(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
    ValidJson(input): ValidJson<SupportRequestInput>,
) -> Result<Created<SupportRequestResponse>, Error> {
    crate::role::require_whole_tenant(&principal, &SUPPORT_REQUEST)?;
    let input = NewSupportRequest {
        tenant_id: input.tenant_id,
        role_id: input.role_id,
        scope: input.scope,
        hours: input.hours,
        reason: input.reason,
        ticket_reference: input.ticket_reference,
    };
    let row = state.support.request(&principal, input).await?;
    Ok(Created::new(format!("/auth/support-requests/{}", row.id), row.into()))
}

/// List the support access requests (platform).
///
/// Requires `auth.support.request`, in the platform tenant. Newest first unless `order=asc`; paged with
/// `limit` / `cursor`.
#[endpoint(
    get,
    path = "/support-requests",
    permission = "auth.support.request",
    operation_id = "list_support_requests",
    params(RequestsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of requests.", body = Page<SupportRequestResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), or not called in the platform tenant (`auth.support_platform_only`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_support_requests(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
    Query(query): Query<RequestsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<SupportRequestResponse>, Error> {
    crate::role::require_whole_tenant(&principal, &SUPPORT_REQUEST)?;
    let statuses = [PENDING, APPROVED, REJECTED, CANCELLED, EXPIRED];
    if query.status.as_deref().is_some_and(|status| !statuses.contains(&status)) {
        return Err(Error::validation(vec![FieldError::new(
            "status",
            "invalid",
            "must be `pending`, `approved`, `rejected`, `cancelled` or `expired`",
        )]));
    }
    let page = PageRequest::try_from(page)?;
    let target = query.tenant_id.map(TenantId::from_uuid);
    let rows = state.support.requests_page(&principal, target, query.status, &page).await?;
    Ok(Page { data: rows.data.into_iter().map(Into::into).collect(), pagination: rows.pagination })
}

/// Show a support access request (platform).
///
/// Requires `auth.support.request`, in the platform tenant.
#[endpoint(
    get,
    path = "/support-requests/{id}",
    permission = "auth.support.request",
    operation_id = "get_support_request",
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The request.", body = Data<SupportRequestResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), or not called in the platform tenant (`auth.support_platform_only`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `auth.support_request_not_found`.", body = Problem),
    )
)]
async fn get_support_request(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<SupportRequestResponse>, Error> {
    crate::role::require_whole_tenant(&principal, &SUPPORT_REQUEST)?;
    Ok(Data { data: state.support.request_one(&principal, id).await?.into() })
}

/// Cancel your support access request while it waits (platform).
///
/// Requires `auth.support.request`, in the platform tenant; only the staff member who asked. The tenant's
/// approval request stops waiting.
#[endpoint(
    post,
    path = "/support-requests/{id}/cancel",
    permission = "auth.support.request",
    operation_id = "cancel_support_request",
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The request, cancelled.", body = Data<SupportRequestResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), or not called in the platform tenant (`auth.support_platform_only`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request of yours with this id; code `auth.support_request_not_found`.", body = Problem),
        (status = 409, description = "It is no longer pending; code `auth.support_request_closed`.", body = Problem),
    )
)]
async fn cancel_support_request(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<SupportRequestResponse>, Error> {
    crate::role::require_whole_tenant(&principal, &SUPPORT_REQUEST)?;
    Ok(Data { data: state.support.cancel_request(&principal, id).await?.into() })
}
