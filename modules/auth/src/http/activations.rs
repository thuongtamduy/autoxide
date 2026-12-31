//! Nâng quyền đúng lúc và tài khoản khẩn cấp: luật kích hoạt của role, lần kích hoạt của người gọi,
//! danh sách cho quản trị. Tool MCP cùng việc ở `tools/activations.rs`; kích hoạt và đánh dấu khẩn cấp đòi phiên đăng
//! nhập vừa xác nhận lại danh tính (service kiểm), nên API key và client OAuth không làm được qua cả hai đường.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::version::Precondition;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::permissions::{ROLES_MANAGE, ROLES_READ, USERS_MANAGE, USERS_READ};
use crate::role::activation::{ActivationInput, ActivationRow, ActivationRuleRow};
use crate::role::emergency::EmergencyRow;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_activation_rule,
        set_activation_rule,
        remove_activation_rule,
        activate_role,
        list_my_activations,
        get_my_activation,
        end_my_activation,
        list_activations,
        mark_emergency,
        unmark_emergency,
        list_emergency_accounts
    ]
}

/// How an eligible role is activated.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ActivationRuleResponse {
    role_id: Uuid,
    /// The longest one activation may last, in minutes.
    #[schema(example = 60)]
    max_minutes: i32,
    /// `true`: an activation waits until another person holding `auth.roles.manage` approves it
    /// (`POST /api/v1/kernel/approvals/{id}/approve`).
    requires_approval: bool,
    updated_by: Option<Uuid>,
    updated_at: Timestamp,
}

impl From<ActivationRuleRow> for ActivationRuleResponse {
    fn from(row: ActivationRuleRow) -> Self {
        ActivationRuleResponse {
            role_id: row.role_id,
            max_minutes: row.max_minutes,
            requires_approval: row.requires_approval,
            updated_by: row.updated_by,
            updated_at: row.updated_at,
        }
    }
}

/// How an eligible role is activated.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActivationRuleRequest {
    /// The longest one activation may last, in minutes (1 to 1440).
    #[schema(example = 60)]
    max_minutes: i32,
    /// `true`: an activation waits for another person's approval.
    #[serde(default)]
    requires_approval: bool,
}

/// One activation of an eligible role.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ActivationResponse {
    id: Uuid,
    user_id: Uuid,
    role_id: Uuid,
    /// The unit of the eligible membership.
    org_id: Uuid,
    /// Why it was activated.
    reason: String,
    /// How long it lasts once in effect.
    minutes: i32,
    /// `pending` (waits for approval), `active`, `rejected`, `ended` (ended early), `expired` or
    /// `cancelled` (ended before approval). An `active` activation past `expires_at` gives nothing.
    #[schema(example = "active")]
    status: String,
    /// The approval request, when the role needs approval.
    approval_id: Option<Uuid>,
    /// Who approved or rejected it.
    decided_by: Option<Uuid>,
    starts_at: Option<Timestamp>,
    expires_at: Option<Timestamp>,
    ended_at: Option<Timestamp>,
    created_at: Timestamp,
}

impl From<ActivationRow> for ActivationResponse {
    fn from(row: ActivationRow) -> Self {
        ActivationResponse {
            id: row.id,
            user_id: row.user_id,
            role_id: row.role_id,
            org_id: row.org_id,
            reason: row.reason,
            minutes: row.minutes,
            status: row.status,
            approval_id: row.approval_id,
            decided_by: row.decided_by,
            starts_at: row.starts_at,
            expires_at: row.expires_at,
            ended_at: row.ended_at,
            created_at: row.created_at,
        }
    }
}

/// An eligible role to activate.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActivateRequest {
    /// A role you are eligible for (see `eligible_role_ids` in `GET /api/v1/auth/me/memberships`).
    role_id: Uuid,
    /// The unit of that eligible membership.
    org_id: Uuid,
    /// Why you need it now, 10 to 500 characters (kept for audit).
    #[schema(example = "Unlock the account of ticket 4812")]
    reason: String,
    /// For how long, at most the role's `max_minutes`.
    #[schema(example = 30)]
    minutes: i32,
}

impl From<ActivateRequest> for ActivationInput {
    fn from(input: ActivateRequest) -> Self {
        ActivationInput {
            role_id: input.role_id,
            org_id: input.org_id,
            reason: input.reason,
            minutes: input.minutes,
        }
    }
}

/// An account marked as an emergency (break-glass) account.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EmergencyAccountResponse {
    user_id: Uuid,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<EmergencyRow> for EmergencyAccountResponse {
    fn from(row: EmergencyRow) -> Self {
        EmergencyAccountResponse {
            user_id: row.user_id,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

/// Which activations to list.
#[derive(Debug, Default, Deserialize, autoxide_kernel::http::Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ActivationsQuery {
    /// Only the activations of this user.
    user_id: Option<Uuid>,
}

fn rule_not_found(role_id: Uuid) -> Error {
    Error::not_found(
        "auth.role_activation_rule_not_found",
        "Role `{role_id}` has no activation rule.",
    )
    .with_param("role_id", role_id)
}

/// See how a role is activated.
///
/// Requires `auth.roles.read`.
#[endpoint(
    get,
    path = "/roles/{id}/activation",
    permission = "auth.roles.read",
    operation_id = "get_role_activation_rule",
    params(("id" = Uuid, Path, description = "Id of the role.")),
    responses(
        (status = 200, description = "The activation rule.", body = Data<ActivationRuleResponse>, headers(("ETag" = String, description = "Version of the rule: send it back in `If-Match` when changing or removing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.roles.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "The role has no activation rule; code `auth.role_activation_rule_not_found`.", body = Problem),
    )
)]
async fn get_activation_rule(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ActivationRuleResponse>, Error> {
    principal.require(&ROLES_READ)?;
    let rule = state.roles.activation_rule(&tenant, id).await?.ok_or_else(|| rule_not_found(id))?;
    Ok(Tagged { version: rule.updated_at, data: rule.into() })
}

/// Let a role be activated just in time.
///
/// Requires `auth.roles.manage`, and you must be able to give the role. Users made eligible for it
/// (`eligible_role_ids` in `PUT /api/v1/auth/users/{id}/memberships`) hold it only while they
/// activate it. Emits `auth.role_activation_rule_set`.
#[endpoint(
    put,
    path = "/roles/{id}/activation",
    permission = "auth.roles.manage",
    operation_id = "set_role_activation_rule",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the role."),
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the rule since; otherwise `412`."),
        ("If-None-Match" = Option<String>, Header, description = "`*`: there was no rule when you looked. When given, the rule is created only if there is still none; otherwise `412`."),
    ),
    request_body = ActivationRuleRequest,
    responses(
        (status = 200, description = "The activation rule now.", body = Data<ActivationRuleResponse>, headers(("ETag" = String, description = "Version of the rule: send it back in `If-Match` when changing or removing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.roles.manage` (code `permission_denied`), or the role has permissions you do not have (code `auth.role_beyond_you`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No role has this id; code `auth.role_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "`max_minutes` is out of range; see `errors`.", body = Problem),
        (status = 412, description = "`If-Match` or `If-None-Match` does not hold: the record changed, was created or was removed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn set_activation_rule(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    seen: Precondition,
    ValidJson(input): ValidJson<ActivationRuleRequest>,
) -> Result<Tagged<ActivationRuleResponse>, Error> {
    principal.require(&ROLES_MANAGE)?;
    let rule = Some((input.max_minutes, input.requires_approval));
    let rule = state.roles.set_activation_rule(&tenant, &principal, id, rule, seen).await?;
    let rule = rule.ok_or_else(|| rule_not_found(id))?;
    Ok(Tagged { version: rule.updated_at, data: rule.into() })
}

/// Stop a role from being activated.
///
/// Requires `auth.roles.manage`. Eligible memberships of the role can no longer be activated;
/// activations waiting for approval or in effect end now (`auth.role_activation_ended`). Emits
/// `auth.role_activation_rule_set`.
#[endpoint(
    delete,
    path = "/roles/{id}/activation",
    permission = "auth.roles.manage",
    operation_id = "remove_role_activation_rule",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the role."),
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the rule is removed only if nobody changed it since; otherwise `412`."),
    ),
    responses(
        (status = 204, description = "Removed (or there was none)."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.roles.manage` (code `permission_denied`), or the role has permissions you do not have (code `auth.role_beyond_you`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No role has this id; code `auth.role_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn remove_activation_rule(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.require(&ROLES_MANAGE)?;
    state.roles.set_activation_rule(&tenant, &principal, id, None, if_match.into()).await?;
    Ok(NoContent)
}

/// Activate a role you are eligible for.
///
/// Signed in with a session, and a recent confirmation of who you are (step-up). The role takes
/// effect at once for `minutes`, or — when the role requires approval — once another person
/// approves the request named in `approval_id`. Emits `auth.role_activated` or
/// `auth.role_activation_requested`.
#[endpoint(
    post,
    path = "/me/role-activations",
    signed_in,
    operation_id = "activate_role",
    request_body = ActivateRequest,
    responses(
        (status = 201, description = "Activated (`active`) or waiting for approval (`pending`).", body = Data<ActivationResponse>),
        (status = 401, description = "Not signed in, no recent confirmation (code `step_up_required`: confirm with `POST /api/v1/auth/me/reauth` and retry), or the session ended meanwhile (`auth.session_ended`).", body = Problem),
        (status = 403, description = "Called with an API key or a token given to an app (`auth.session_required`), you are not eligible for this role in this unit (`auth.role_not_eligible`), the role requires two-step sign-in and your account has no second factor (`auth.role_requires_mfa`), or the account is disabled (`auth.user_disabled`).", body = Problem),
        (status = 409, description = "The role is already active or waiting for approval for you in this unit; code `auth.role_activation_exists`.", body = Problem),
        (status = 422, description = "The role cannot be activated, the reason is too short or long, or `minutes` is out of range; see `errors`.", body = Problem),
    )
)]
async fn activate_role(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ActivateRequest>,
) -> Result<Created<ActivationResponse>, Error> {
    let row = state.roles.activate(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/auth/me/role-activations/{}", row.id), row.into()))
}

/// List your role activations.
///
/// Signed in. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/me/role-activations",
    signed_in,
    operation_id = "list_my_role_activations",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your activations.", body = Page<ActivationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
async fn list_my_activations(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<ActivationResponse>, Error> {
    let page = PageRequest::try_from(query)?;
    let page = state.roles.activations_page(&tenant, Some(principal.user_id()), &page).await?;
    Ok(page.map(ActivationResponse::from))
}

/// Get one of your role activations.
///
/// Signed in.
#[endpoint(
    get,
    path = "/me/role-activations/{id}",
    signed_in,
    operation_id = "get_my_role_activation",
    params(("id" = Uuid, Path, description = "Id of the activation.")),
    responses(
        (status = 200, description = "The activation.", body = Data<ActivationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No activation of yours has this id; code `auth.role_activation_not_found`.", body = Problem),
    )
)]
async fn get_my_activation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ActivationResponse>, Error> {
    let row = state.roles.my_activation(&tenant, principal.user_id(), id).await?;
    Ok(Data { data: row.into() })
}

/// End one of your role activations early.
///
/// Signed in with a session (not an API key or an app's token). A pending one is cancelled. Ending one already over changes nothing. Emits
/// `auth.role_activation_ended`.
#[endpoint(
    delete,
    path = "/me/role-activations/{id}",
    signed_in,
    operation_id = "end_my_role_activation",
    params(("id" = Uuid, Path, description = "Id of the activation.")),
    responses(
        (status = 200, description = "The activation after ending it.", body = Data<ActivationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key or a token given to an app; sign in with your password (code `auth.session_required`).", body = Problem),
        (status = 404, description = "No activation of yours has this id; code `auth.role_activation_not_found`.", body = Problem),
    )
)]
async fn end_my_activation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ActivationResponse>, Error> {
    super::require_session(&principal)?;
    let row = state.roles.end_activation(&tenant, &principal, id).await?;
    Ok(Data { data: row.into() })
}

/// List role activations of the tenant.
///
/// Requires `auth.users.read` over the whole tenant. Newest first unless `order=asc`; `user_id`
/// narrows to one user.
#[endpoint(
    get,
    path = "/role-activations",
    permission = "auth.users.read",
    operation_id = "list_role_activations",
    params(ActivationsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of activations.", body = Page<ActivationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
async fn list_activations(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<ActivationsQuery>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ActivationResponse>, Error> {
    // Lần kích hoạt của cả khách (kèm lý do): chỉ người đọc được người dùng ở cả khách.
    principal.require_at_root(&USERS_READ)?;
    let page = PageRequest::try_from(query)?;
    let page = state.roles.activations_page(&tenant, filter.user_id, &page).await?;
    Ok(page.map(ActivationResponse::from))
}

/// Mark an account as an emergency (break-glass) account.
///
/// Requires `auth.users.manage`, holding every permission, a session and a recent confirmation of
/// who you are: only a person does this, an AI agent cannot, not even with an approval. The account must hold the built-in `admin` role at the root unit. Every sign-in of
/// it then emits `auth.emergency_sign_in`, for every administrator to check. Emits
/// `auth.emergency_account_set`.
#[endpoint(
    put,
    path = "/users/{id}/emergency",
    permission = "auth.users.manage",
    operation_id = "mark_emergency_account",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 204, description = "Marked (or it already was)."),
        (status = 401, description = "Not signed in, or no recent confirmation (code `step_up_required`).", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), not holding every permission (`auth.emergency_admin_only`), or called with an API key (`auth.session_required`).", body = Problem),
        (status = 404, description = "No staff user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The account does not hold the built-in `admin` role at the root unit; code `auth.emergency_needs_admin`. Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
    )
)]
async fn mark_emergency(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&USERS_MANAGE)?;
    state.roles.set_emergency(&tenant, &principal, id, true).await?;
    Ok(NoContent)
}

/// Remove the emergency mark of an account.
///
/// Same rules as marking it. Emits `auth.emergency_account_set`.
#[endpoint(
    delete,
    path = "/users/{id}/emergency",
    permission = "auth.users.manage",
    operation_id = "unmark_emergency_account",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 204, description = "Removed (or it was not marked)."),
        (status = 401, description = "Not signed in, or no recent confirmation (code `step_up_required`).", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), not holding every permission (`auth.emergency_admin_only`), or called with an API key (`auth.session_required`).", body = Problem),
        (status = 404, description = "No staff user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
    )
)]
async fn unmark_emergency(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&USERS_MANAGE)?;
    state.roles.set_emergency(&tenant, &principal, id, false).await?;
    Ok(NoContent)
}

/// List the emergency (break-glass) accounts.
///
/// Requires `auth.users.read`. Oldest first unless `order=desc`.
#[endpoint(
    get,
    path = "/emergency-accounts",
    permission = "auth.users.read",
    operation_id = "list_emergency_accounts",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of emergency accounts.", body = Page<EmergencyAccountResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
async fn list_emergency_accounts(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<EmergencyAccountResponse>, Error> {
    principal.require(&USERS_READ)?;
    let page = PageRequest::try_from(query)?;
    Ok(state
        .roles
        .emergency_page(&tenant, &principal, &page)
        .await?
        .map(EmergencyAccountResponse::from))
}
