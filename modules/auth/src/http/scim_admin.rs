//! Quản trị SCIM của khách (envelope chung của Autoxide): token SCIM cho hệ thống danh tính, nhóm
//! nó đẩy sang và luật ánh xạ nhóm → role ở nút.
//! Cần `auth.scim.manage`.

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
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::permissions::{SCIM_MANAGE, SCIM_READ};
use crate::scim::{
    BASE_PATH, CreatedScimToken, CreatorStatus, GroupMapping, GroupSummary, ScimToken,
};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        list_scim_tokens,
        create_scim_token,
        revoke_scim_token,
        list_scim_groups,
        list_scim_group_mappings,
        create_scim_group_mapping,
        delete_scim_group_mapping,
        approve_scim_group_member
    ]
}

/// A SCIM token of the tenant, without its secret.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ScimTokenResponse {
    id: Uuid,
    /// Name to recognise the token, e.g. the identity provider it is set up in.
    #[schema(example = "Microsoft Entra ID")]
    name: String,
    /// Start and end of the token, to recognise it; never the whole token.
    #[schema(example = "axscim1_…k3Fq")]
    prefix: String,
    /// The user who created it.
    created_by: Uuid,
    created_at: Timestamp,
    /// Last time the identity provider used it (to within 5 minutes); `null`: never.
    last_used_at: Option<Timestamp>,
    /// When the token stops working; the identity provider then gets 401 until it holds a new
    /// token.
    expires_at: Option<Timestamp>,
    /// Addresses or ranges the identity provider may call from; empty: any.
    #[schema(example = json!(["203.0.113.0/24"]))]
    allowed_ips: Vec<String>,
    /// State of the token's creator. A SCIM token can do only what its creator can do now. In every
    /// case other than `active` (`disabled`, `deleted`, `missing_permission`: the creator lost
    /// `auth.scim.manage`), every request with the token is refused with 403, reads included: create a
    /// new token from an account with the needed roles and revoke this one. `active` does not mean the
    /// creator still holds every role your group mappings give.
    creator_status: ScimTokenCreatorStatus,
}

/// State of the person who created a SCIM token.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScimTokenCreatorStatus {
    /// Active and still holds `auth.scim.manage`. (The token is still limited to the roles the
    /// creator holds now.)
    Active,
    /// The creator's account is disabled.
    Disabled,
    /// The creator's account was deleted.
    Deleted,
    /// The creator no longer holds `auth.scim.manage`.
    MissingPermission,
}

impl From<CreatorStatus> for ScimTokenCreatorStatus {
    fn from(status: CreatorStatus) -> Self {
        match status {
            CreatorStatus::Active => Self::Active,
            CreatorStatus::Disabled => Self::Disabled,
            CreatorStatus::Deleted => Self::Deleted,
            CreatorStatus::MissingPermission => Self::MissingPermission,
        }
    }
}

impl ScimTokenResponse {
    fn new(token: ScimToken, creator_status: CreatorStatus) -> Self {
        ScimTokenResponse {
            id: token.id,
            name: token.name,
            prefix: token.prefix,
            created_by: token.created_by,
            created_at: token.created_at,
            last_used_at: token.last_used_at,
            expires_at: token.expires_at,
            allowed_ips: token
                .allowed_ips
                .as_deref()
                .map(|ips| ips.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
            creator_status: creator_status.into(),
        }
    }
}

/// A SCIM token just created: the only time its secret is shown.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CreatedScimTokenResponse {
    #[serde(flatten)]
    token: ScimTokenResponse,
    /// The token itself (`axscim1_…`). Paste it into the identity provider as the secret token /
    /// API token; it is not shown again.
    token_secret: String,
    /// Path of the SCIM endpoint on this server; put the server's public address in front of it
    /// for the identity provider's "tenant URL" / "base URL".
    #[schema(example = "/api/v1/auth/scim/v2")]
    scim_base_path: String,
}

impl From<CreatedScimToken> for CreatedScimTokenResponse {
    fn from(created: CreatedScimToken) -> Self {
        CreatedScimTokenResponse {
            // Vừa tạo bằng phiên của người có `auth.scim.manage`.
            token: ScimTokenResponse::new(created.token, CreatorStatus::Active),
            token_secret: created.secret,
            scim_base_path: BASE_PATH.to_owned(),
        }
    }
}

/// A new SCIM token.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateScimTokenRequest {
    /// 1–100 characters, e.g. the identity provider it is for.
    #[schema(example = "Microsoft Entra ID")]
    name: String,
    /// Days until the token stops working, 1 to 365 (default 365). Rotate before then.
    #[serde(default)]
    expires_in_days: Option<i64>,
    /// Addresses or ranges (`203.0.113.0/24`) the identity provider calls from, at most 50; a call
    /// from elsewhere gets 401. Empty or left out: any address.
    #[serde(default)]
    allowed_ips: Vec<String>,
}

/// List the SCIM tokens of the tenant.
///
/// Requires `auth.scim.read` or `auth.scim.manage`. Newest first unless `order=asc`; paged with `limit` / `cursor`;
/// secrets are never listed. `creator_status` tells whether a token's creator was disabled,
/// deleted or lost `auth.scim.manage`: such a token must be rotated, or the provider's changes are
/// refused.
#[endpoint(
    get,
    path = "/scim/tokens",
    permission = ["auth.scim.read", "auth.scim.manage"],
    operation_id = "list_scim_tokens",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the tenant's SCIM tokens, newest first.", body = Page<ScimTokenResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.read` or `auth.scim.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_scim_tokens(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ScimTokenResponse>, Error> {
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    list_tokens(&state, &tenant, &principal, PageRequest::try_from(page)).await
}

/// Thân của `list_scim_tokens`; tool MCP cùng gọi hàm này.
pub(crate) async fn list_tokens(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    page: Result<PageRequest, Error>,
) -> Result<Page<ScimTokenResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    let page = page?;
    let tokens = state.scim.tokens_page(tenant, &page).await?;
    let statuses = state.scim.creator_statuses(tenant, &tokens.data).await?;
    Ok(tokens.map(|token| {
        let status = statuses.get(&token.id).copied().unwrap_or(CreatorStatus::Deleted);
        ScimTokenResponse::new(token, status)
    }))
}

/// Create a SCIM token for the tenant's identity provider.
///
/// Requires `auth.scim.manage`, the plan feature `auth.scim` and a recent sign-in (a session, not an API key; `POST /api/v1/auth/me/reauth` after a while). The identity provider (Entra ID,
/// Okta, Google Workspace) calls the SCIM endpoint (`scim_base_path`) with it to create, change
/// and disable staff accounts and groups. The secret is in the response only. Rotate by creating a
/// new token, switching the provider to it, then revoking the old one; a tenant has at most 5.
#[endpoint(
    post,
    path = "/scim/tokens",
    permission = "auth.scim.manage",
    operation_id = "create_scim_token",
    request_body = CreateScimTokenRequest,
    responses(
        (status = 201, description = "The token was created; `token_secret` holds it.", body = Data<CreatedScimTokenResponse>),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), the session ended (code `auth.session_ended`), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.manage` (code `permission_denied`), the plan does not include `auth.scim` (code `feature_not_enabled`), the request used an API key (code `auth.session_required`), you entered this tenant through a delegation or support access (code `auth.home_account_required`), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 409, description = "The tenant already has 5 SCIM tokens; code `auth.scim_token_limit`.", body = Problem),
        (status = 422, description = "`name` is empty or longer than 100 characters, `expires_in_days` is not 1 to 365, or an `allowed_ips` entry is not an address or range; code `validation_failed`, see `errors`.", body = Problem),
    )
)]
async fn create_scim_token(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateScimTokenRequest>,
) -> Result<Created<CreatedScimTokenResponse>, Error> {
    principal.require(&SCIM_MANAGE)?;
    let input = crate::scim::NewScimToken {
        name: input.name,
        expires_in_days: input.expires_in_days,
        allowed_ips: input.allowed_ips,
    };
    let created = state.scim.create_token(&tenant, &principal, input).await?;
    Ok(Created::new(format!("/auth/scim/tokens/{}", created.token.id), created.into()))
}

/// Revoke a SCIM token.
///
/// Requires `auth.scim.manage`. The identity provider using it is refused at once.
#[endpoint(
    delete,
    path = "/scim/tokens/{id}",
    permission = "auth.scim.manage",
    operation_id = "revoke_scim_token",
    params(("id" = Uuid, Path, description = "Id of the token.")),
    responses(
        (status = 204, description = "The token was revoked."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No SCIM token of the tenant has this id; code `auth.scim_token_not_found`.", body = Problem),
    )
)]
async fn revoke_scim_token(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&SCIM_MANAGE)?;
    state.scim.revoke_token(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// A group pushed by the identity provider, for administrators.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ScimGroupSummaryResponse {
    id: Uuid,
    #[schema(example = "Sales")]
    display_name: String,
    external_id: Option<String>,
    /// How many people are in it.
    members: u64,
    /// How many mapping rules it has; `0`: its members get no roles from it (also listed in the
    /// work inbox as `auth.scim_unmapped_groups`).
    mappings: u64,
    updated_at: Timestamp,
}

impl From<GroupSummary> for ScimGroupSummaryResponse {
    fn from(summary: GroupSummary) -> Self {
        ScimGroupSummaryResponse {
            id: summary.group.id,
            display_name: summary.group.display_name,
            external_id: summary.group.external_id,
            members: summary.members,
            mappings: summary.mappings,
            updated_at: summary.group.updated_at,
        }
    }
}

/// A mapping rule: members of the group hold the role at the unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ScimGroupMappingResponse {
    id: Uuid,
    group_id: Uuid,
    /// Organization unit; the tenant's id is the root unit.
    org_id: Uuid,
    role_id: Uuid,
    created_by: Uuid,
    created_at: Timestamp,
}

impl From<GroupMapping> for ScimGroupMappingResponse {
    fn from(row: GroupMapping) -> Self {
        ScimGroupMappingResponse {
            id: row.id,
            group_id: row.group_id,
            org_id: row.org_id,
            role_id: row.role_id,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

/// A mapping rule just created, with what happened to each member of the group.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CreatedScimGroupMappingResponse {
    #[serde(flatten)]
    mapping: ScimGroupMappingResponse,
    /// Members of the group whose roles were brought in line with the rule: they hold the role at
    /// the unit now — through this rule, or because they already had it (by hand, or from another
    /// group).
    granted_user_ids: Vec<Uuid>,
    /// Members waiting for approval: the SCIM token that added them to the group, or the account's
    /// voucher (whoever's SCIM token created it or last changed its email), could not give this role,
    /// so the rule does not give it to them — e.g. accounts or members a low-rights token created or
    /// added. Approve each one you vouch for with
    /// `POST /api/v1/auth/scim/groups/{group_id}/members/{user_id}/approve`.
    waiting_user_ids: Vec<Uuid>,
    /// Members who could not be given the role (e.g. the plan's staff limit is reached), with the
    /// error code. The rule stays; they get the role on the next sync that succeeds for them.
    failed: Vec<ScimSyncFailure>,
}

/// A member a SCIM sync could not update.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ScimSyncFailure {
    user_id: Uuid,
    /// Stable error code, e.g. `limit_exceeded`.
    code: String,
    /// What went wrong, in English.
    message: String,
}

impl From<(Uuid, Error)> for ScimSyncFailure {
    fn from((user_id, error): (Uuid, Error)) -> Self {
        // Lỗi nội bộ không lộ chi tiết ra ngoài; lỗi đầy đủ đã ghi log ở `ScimService::sync_in`.
        let message = if error.kind() == autoxide_kernel::error::ErrorKind::Internal {
            "Internal error.".to_owned()
        } else {
            error.message()
        };
        ScimSyncFailure { user_id, code: error.code().to_owned(), message }
    }
}

/// Approving a member of a SCIM group.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApproveScimMemberRequest {
    /// The account's email as you saw it when you decided to approve (`GET /api/v1/auth/users/{id}`):
    /// you vouch for it. Approving needs `auth.read_personal`, so that you saw it unmasked.
    #[validate(length(min = 1, max = 320))]
    email: String,
}

/// A group member just approved.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ApprovedScimMemberResponse {
    group_id: Uuid,
    user_id: Uuid,
    /// You: the group's rules now judge this member by your rights.
    approved_by: Uuid,
    /// `true` when the member's roles were brought in line with the group's rules; `false` when that
    /// failed (see `failure`). The approval stays; the next sync that succeeds gives the roles.
    synced: bool,
    /// Why the member's roles could not be updated, e.g. the plan's staff limit.
    failure: Option<ScimSyncFailure>,
}

/// A new mapping rule.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateScimGroupMappingRequest {
    /// A SCIM group of the tenant (`GET /api/v1/auth/scim/groups`).
    group_id: Uuid,
    /// The unit where members get the role; the tenant's id for the root unit.
    org_id: Uuid,
    /// The role members get there.
    role_id: Uuid,
}

/// List the groups the identity provider pushed.
///
/// Requires `auth.scim.read` or `auth.scim.manage`. With member and mapping-rule counts, oldest first unless
/// `order=desc`.
#[endpoint(
    get,
    path = "/scim/groups",
    permission = ["auth.scim.read", "auth.scim.manage"],
    operation_id = "list_scim_groups",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of groups.", body = Page<ScimGroupSummaryResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.read` or `auth.scim.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; code `validation_failed`.", body = Problem),
    )
)]
async fn list_scim_groups(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<ScimGroupSummaryResponse>, Error> {
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    list_groups(&state, &tenant, &principal, PageRequest::try_from(query)).await
}

/// Thân của `list_scim_groups`; tool MCP cùng gọi hàm này.
pub(crate) async fn list_groups(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    page: Result<PageRequest, Error>,
) -> Result<Page<ScimGroupSummaryResponse>, Error> {
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    let page = page?;
    Ok(state.scim.group_summaries(tenant, &page).await?.map(ScimGroupSummaryResponse::from))
}

/// List the mapping rules from SCIM groups to roles.
///
/// Requires `auth.scim.read` or `auth.scim.manage`. Newest first unless `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/scim/group-mappings",
    permission = ["auth.scim.read", "auth.scim.manage"],
    operation_id = "list_scim_group_mappings",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the tenant's mapping rules, newest first.", body = Page<ScimGroupMappingResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.read` or `auth.scim.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_scim_group_mappings(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ScimGroupMappingResponse>, Error> {
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    list_mappings(&state, &tenant, &principal, PageRequest::try_from(page)).await
}

/// Thân của `list_scim_group_mappings`; tool MCP cùng gọi hàm này.
pub(crate) async fn list_mappings(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    page: Result<PageRequest, Error>,
) -> Result<Page<ScimGroupMappingResponse>, Error> {
    principal.require_any(&[&SCIM_READ, &SCIM_MANAGE])?;
    let page = page?;
    let rows = state.scim.mappings_page(tenant, &page).await?;
    Ok(rows.map(ScimGroupMappingResponse::from))
}

/// Map a SCIM group to a role at a unit.
///
/// Requires `auth.scim.manage`, and you must be able to give that role at that unit yourself (the
/// unit is in your scope, you hold every permission of the role; `admin` only at the root). Every
/// current member of the group gets the role at once if the SCIM token that added them could give it
/// too (`granted_user_ids`); the others wait for approval (`waiting_user_ids`), so a low-rights token
/// cannot add people to a group with no rules and have an administrator's rule raise them later.
/// Later members get the role when they join, if the SCIM token's creator can give it.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/scim/group-mappings",
    permission = "auth.scim.manage", approval = "agent",
    operation_id = "create_scim_group_mapping",
    request_body = CreateScimGroupMappingRequest,
    responses(
        (status = 201, description = "The rule was created and applied to the group's members: those who hold the role now are in `granted_user_ids`, those waiting for approval in `waiting_user_ids`, those who could not be given it (e.g. the plan's staff limit) in `failed`.", body = Data<CreatedScimGroupMappingResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.manage` (code `permission_denied`), the plan does not include `auth.scim` (code `feature_not_enabled`), the unit is not active (code `org_frozen`), or the role has permissions you do not have as widely as it would cover at the unit (code `auth.role_beyond_you`; `errors` names the role).", body = Problem),
        (status = 404, description = "No SCIM group has this id; code `auth.scim_group_not_found`.", body = Problem),
        (status = 409, description = "The same rule exists (code `auth.scim_mapping_taken`).", body = Problem),
        (status = 422, description = "The unit or role is unknown or out of your scope; see `errors`.", body = Problem),
    )
)]
async fn create_scim_group_mapping(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateScimGroupMappingRequest>,
) -> Result<Created<CreatedScimGroupMappingResponse>, Error> {
    let body =
        create_mapping(&state, &tenant, &principal, input.group_id, input.org_id, input.role_id)
            .await?;
    let location = format!("/auth/scim/group-mappings/{}", body.mapping.id);
    Ok(Created::new(location, body))
}

/// Thân của `create_scim_group_mapping`; tool MCP cùng gọi hàm này.
pub(crate) async fn create_mapping(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    group_id: Uuid,
    org_id: Uuid,
    role_id: Uuid,
) -> Result<CreatedScimGroupMappingResponse, Error> {
    principal.require(&SCIM_MANAGE)?;
    let (row, report) =
        state.scim.create_mapping(tenant, principal, group_id, org_id, role_id).await?;
    let failed = report.failed.into_iter().map(ScimSyncFailure::from).collect();
    Ok(CreatedScimGroupMappingResponse {
        mapping: row.into(),
        granted_user_ids: report.synced,
        waiting_user_ids: report.waiting.into_iter().map(|(user_id, _)| user_id).collect(),
        failed,
    })
}

/// Remove a mapping rule.
///
/// Requires `auth.scim.manage`, and you must be able to give the rule's role at its unit yourself.
/// Members of the group lose the role at once, unless another group or a hand-made membership gives
/// it too.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/scim/group-mappings/{id}",
    permission = "auth.scim.manage", approval = "agent",
    operation_id = "delete_scim_group_mapping",
    params(("id" = Uuid, Path, description = "Id of the rule.")),
    responses(
        (status = 204, description = "The rule was removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.manage` (code `permission_denied`), or you cannot give the rule's role at its unit yourself, so you cannot take it away either (code `auth.role_beyond_you`).", body = Problem),
        (status = 404, description = "No rule has this id; code `auth.scim_mapping_not_found`.", body = Problem),
        (status = 409, description = "Removing it would leave the tenant without an active administrator; code `auth.last_admin`.", body = Problem),
    )
)]
async fn delete_scim_group_mapping(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&SCIM_MANAGE)?;
    state.scim.delete_mapping(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Approve a member of a SCIM group.
///
/// Requires `auth.scim.manage`, and you must be able to give every role the group's rules give
/// (`auth.role_beyond_you` otherwise). A group's rules give a role only when both the SCIM token that
/// added the member (its creator, as of now) and the account's voucher (whoever's SCIM token created
/// it, last changed its email, or approved it) could give it; the others wait (`waiting_user_ids`
/// when a rule is created). Approving makes you the one the rules judge this membership by — also for
/// rules added later, as long as you can give their roles — and, when the account's voucher could not
/// give the group's roles, makes you its voucher: its passwords, sessions, API keys and other ways in
/// are revoked first, in the same step. Send the account's email as you saw it: you vouch for that
/// email, and the approval is refused (`409`) if it changed since. Becoming the voucher counts for the
/// account's other groups too: even approving it in a group with a low role lets rules give it any role
/// you could give. Safe to repeat.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/scim/groups/{id}/members/{user_id}/approve",
    permission = "auth.scim.manage", approval = "agent",
    operation_id = "approve_scim_group_member",
    params(
        ("id" = Uuid, Path, description = "Id of the SCIM group."),
        ("user_id" = Uuid, Path, description = "Id of the member."),
    ),
    request_body = ApproveScimMemberRequest,
    responses(
        (status = 200, description = "The member is approved; `synced` says whether the roles were given.", body = Data<ApprovedScimMemberResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.scim.manage` or `auth.read_personal` (code `permission_denied`), the plan does not include `auth.scim` (code `feature_not_enabled`), or a rule of the group gives a role you cannot give (code `auth.role_beyond_you`), or you approve yourself while your memberships have conditions (code `auth.own_conditions`), or you entered this tenant through a delegation or support access (code `auth.home_account_required`).", body = Problem),
        (status = 404, description = "No SCIM group has this id (code `auth.scim_group_not_found`), or the user is not a member of it (code `auth.scim_member_not_found`).", body = Problem),
        (status = 409, description = "The account's email is not the `email` you sent: it changed (code `auth.scim_member_email_changed`). Look at the account again.", body = Problem),
        (status = 422, description = "`email` is missing; see `errors`.", body = Problem),
    )
)]
async fn approve_scim_group_member(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path((group_id, user_id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<ApproveScimMemberRequest>,
) -> Result<Data<ApprovedScimMemberResponse>, Error> {
    let data = approve_member(&state, &tenant, &principal, group_id, user_id, &input.email).await?;
    Ok(Data { data })
}

/// Thân của `approve_scim_group_member`; tool MCP cùng gọi hàm này.
pub(crate) async fn approve_member(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    group_id: Uuid,
    user_id: Uuid,
    email: &str,
) -> Result<ApprovedScimMemberResponse, Error> {
    principal.require(&SCIM_MANAGE)?;
    let report = state.scim.approve_member(tenant, principal, group_id, user_id, email).await?;
    let failure = report.failed.into_iter().next().map(ScimSyncFailure::from);
    Ok(ApprovedScimMemberResponse {
        group_id,
        user_id,
        approved_by: principal.user_id(),
        synced: failure.is_none(),
        failure,
    })
}
