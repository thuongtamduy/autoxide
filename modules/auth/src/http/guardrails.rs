//! Endpoint rào quyền tối đa cho khách con.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::version::Precondition;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::guardrail::GuardrailView;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![list_guardrails, applied_guardrails, set_guardrail, remove_guardrail]
}

/// The most permissions a tenant below this one can use.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct GuardrailResponse {
    /// The tenant limited by the guardrail (and every tenant below it).
    tenant_id: Uuid,
    /// The tenant above it that set the guardrail.
    set_by_tenant_id: Uuid,
    /// The permissions roles there may still grant, sorted by name. Any other permission is
    /// refused with `permission_denied` and `reason: outside_guardrail`, even for administrators.
    #[schema(example = json!(["content.read", "content.write"]))]
    max_permissions: Vec<String>,
    /// Who set it last, and when.
    updated_by: Uuid,
    updated_at: Timestamp,
    /// Version of the guardrail: the tenant that set it sends it as it is in `If-Match` (MCP: `version`) when changing or
    /// removing it.
    #[schema(example = "\"1766570000000000\"")]
    version: String,
}

impl From<GuardrailView> for GuardrailResponse {
    fn from(view: GuardrailView) -> Self {
        GuardrailResponse {
            tenant_id: view.tenant_id,
            set_by_tenant_id: view.set_by_tenant_id,
            max_permissions: view.max_permissions,
            updated_by: view.updated_by,
            updated_at: view.updated_at,
            version: autoxide_kernel::version::etag(view.updated_at),
        }
    }
}

/// The guardrails that limit this tenant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AppliedGuardrailsResponse {
    /// The most permissions anyone can use in this tenant: what every guardrail allows together,
    /// sorted by name. `null` when no guardrail limits this tenant.
    #[schema(example = json!(["content.read"]))]
    max_permissions: Option<Vec<String>>,
    /// Every guardrail on the way from the top tenant to this one.
    guardrails: Vec<GuardrailResponse>,
}

/// A guardrail to set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuardrailRequest {
    /// The permissions roles of that tenant may grant at most (see
    /// `GET /api/v1/auth/permissions`). `[]` leaves no permission.
    #[schema(example = json!(["content.read", "content.write"]))]
    max_permissions: Vec<String>,
}

/// List the guardrails this tenant set for tenants below it.
///
/// Requires `auth.guardrails.read` or `auth.guardrails.manage`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/guardrails",
    permission = ["auth.guardrails.read", "auth.guardrails.manage"],
    operation_id = "list_guardrails",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of guardrails.", body = Page<GuardrailResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.guardrails.read` or `auth.guardrails.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
async fn list_guardrails(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<GuardrailResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422 (luật `permission-first` của xtask).
    principal.require_any(&[
        &crate::permissions::GUARDRAILS_READ,
        &crate::permissions::GUARDRAILS_MANAGE,
    ])?;
    let page = PageRequest::try_from(query)?;
    Ok(state.guardrails.list_set(&principal, &page).await?.map(GuardrailResponse::from))
}

/// See the guardrails that limit this tenant.
///
/// Requires `auth.roles.read`. Tenants above this one may set the most permissions anyone here can
/// use; this lists them and what they allow together.
#[endpoint(
    get,
    path = "/guardrails/applied",
    permission = "auth.roles.read",
    operation_id = "applied_guardrails",
    responses(
        (status = 200, description = "The guardrails on this tenant.", body = Data<AppliedGuardrailsResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.roles.read`; code `permission_denied`.", body = Problem),
    )
)]
async fn applied_guardrails(
    State(state): State<Arc<HttpState>>,
    principal: Principal,
) -> Result<Data<AppliedGuardrailsResponse>, Error> {
    Ok(Data { data: applied(&state, &principal).await? })
}

/// Thân của `applied_guardrails`; tool MCP cùng gọi hàm này.
pub(crate) async fn applied(
    state: &HttpState,
    principal: &Principal,
) -> Result<AppliedGuardrailsResponse, Error> {
    let (rails, allowed) = state.guardrails.applied(principal).await?;
    let guardrails = rails.into_iter().map(GuardrailResponse::from).collect();
    Ok(AppliedGuardrailsResponse { max_permissions: allowed, guardrails })
}

/// Set the most permissions a tenant below this one can use.
///
/// Requires `auth.guardrails.manage`, from this tenant's own accounts (not while working in another
/// tenant). The tenant must be below this one in the tenant tree. Takes effect for that tenant
/// and every tenant below it, for every role including administrators, within 30 seconds on every
/// server. Guardrails set by several tenants above all apply: a tenant cannot widen what a tenant
/// above it allowed. Widening a guardrail does not bring back a ban the tenant lifted while the
/// permission was outside it: anyone there could lift such a ban (it gave nobody anything), so
/// check that tenant's roles for bans you want back before widening.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    put,
    path = "/guardrails/{tenant_id}",
    permission = "auth.guardrails.manage", approval = "agent",
    operation_id = "set_guardrail",
    params(
        ("tenant_id" = Uuid, Path, description = "Id of the tenant below this one."),
        ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the change is made only if nobody changed the guardrail since; otherwise `412`."),
        ("If-None-Match" = Option<String>, Header, description = "`*`: there was no guardrail when you looked. When given, the guardrail is created only if there is still none; otherwise `412`."),
    ),
    request_body = GuardrailRequest,
    responses(
        (status = 200, description = "The guardrail as set.", body = Data<GuardrailResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.guardrails.manage` (code `permission_denied`), or the tenant is not below this one (code `auth.guardrail_not_a_child`).", body = Problem),
        (status = 422, description = "A permission is unknown; code `validation_failed`, see `errors`.", body = Problem),
        (status = 412, description = "`If-Match` or `If-None-Match` does not hold: the record changed, was created or was removed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn set_guardrail(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(child): Path<Uuid>,
    seen: Precondition,
    ValidJson(input): ValidJson<GuardrailRequest>,
) -> Result<Data<GuardrailResponse>, Error> {
    let view =
        state.guardrails.set(&tenant, &principal, child, input.max_permissions, seen).await?;
    Ok(Data { data: view.into() })
}

/// Remove the guardrail this tenant set for a tenant below it.
///
/// Requires `auth.guardrails.manage`. Guardrails set by other tenants above stay.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/guardrails/{tenant_id}",
    permission = "auth.guardrails.manage", approval = "agent",
    operation_id = "remove_guardrail",
    params(
        ("tenant_id" = Uuid, Path, description = "Id of the tenant below this one."),
        ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, it is removed only if nobody changed the guardrail since; otherwise `412`."),
    ),
    responses(
        (status = 204, description = "The guardrail was removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.guardrails.manage` (code `permission_denied`), or the tenant is not below this one (code `auth.guardrail_not_a_child`).", body = Problem),
        (status = 404, description = "This tenant set no guardrail for it; code `auth.guardrail_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn remove_guardrail(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(child): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    state.guardrails.remove(&tenant, &principal, child, if_match.into()).await?;
    Ok(NoContent)
}
