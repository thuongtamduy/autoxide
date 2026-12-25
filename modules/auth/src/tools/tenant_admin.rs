//! Tool MCP quản trị phía tenant: API key của người khác, xoá tài khoản dịch vụ, nhà cung cấp OIDC, guardrail,
//! delegation, SCIM, gửi lại lời mời. Mỗi tool gọi đúng service (hay hàm dùng chung `pub(crate)` trong `http/`) mà
//! endpoint REST cùng tên gọi, với cùng permission và cùng cơ chế duyệt. Cố ý không có: tạo API key / token SCIM
//! (trả secret, cần phiên vừa xác nhận lại), duyệt API key, cấp delegation và quyền hỗ trợ (trao quyền xuyên tenant,
//! do người quyết định).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionedIdInput};
use crate::http::HttpState;
use crate::http::api_keys::{ApiKeyResponse, ManagedApiKeyResponse};
use crate::http::delegations::ChildTenantResponse;
use crate::http::delegations::{DelegationResponse, Direction};
use crate::http::guardrails::GuardrailResponse;
use crate::http::invitations::InvitationResponse;
use crate::http::oidc_providers::ProviderResponse;
use crate::http::scim_admin::{
    ApprovedScimMemberResponse, CreatedScimGroupMappingResponse, ScimGroupMappingResponse,
    ScimGroupSummaryResponse, ScimTokenResponse,
};
use crate::permissions::{
    API_KEYS_MANAGE, DELEGATIONS_MANAGE, DELEGATIONS_READ, GUARDRAILS_MANAGE, GUARDRAILS_READ,
    INVITATIONS_MANAGE, OIDC_READ, SCIM_MANAGE, SCIM_READ, SERVICE_ACCOUNTS_MANAGE,
    SERVICE_ACCOUNTS_READ,
};

/// Which API keys to list, across all users; paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListAllApiKeysInput {
    /// Only the keys of this user.
    user_id: Option<Uuid>,
    /// Only keys in this state: `active` or `pending` (waiting for approval). Without `auth.api_keys.manage` you
    /// always get `pending` keys only.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// A service account, and which page of its API keys.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServiceAccountKeysInput {
    /// Id of the service account.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// A guardrail to set on a tenant below this one.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetGuardrailInput {
    /// The tenant to limit (below this one).
    tenant_id: Uuid,
    /// The permissions its roles may grant at most (see `list_permissions`). `[]` leaves no permission.
    max_permissions: Vec<String>,
    /// The `version` of the record you read (`list_guardrails`). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

/// The guardrail of a tenant below this one.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveGuardrailInput {
    /// Id of the tenant.
    tenant_id: Uuid,
    /// The `version` of the record you read (`list_guardrails`). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

/// Which delegations to list; paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDelegationsInput {
    /// `outgoing` (given by this tenant to its children, the default) or `incoming` (received from tenants above).
    #[schema(inline)]
    direction: Option<Direction>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// An invitation to send again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResendInvitationInput {
    /// Id of the invitation.
    id: Uuid,
    /// Language of the mail, `en` or `vi` (an `Accept-Language` value works too); omit for your account's language,
    /// else English.
    #[validate(length(max = 200))]
    language: Option<String>,
}

/// A rule that gives the members of a SCIM group a role.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateScimMappingInput {
    /// A SCIM group of the tenant (`list_scim_groups`).
    group_id: Uuid,
    /// The unit where members get the role; the tenant's id for the root unit.
    org_id: Uuid,
    /// The role members get there.
    role_id: Uuid,
}

/// A group member to approve.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApproveScimMemberInput {
    /// Id of the SCIM group.
    group_id: Uuid,
    /// Id of the member (a user).
    user_id: Uuid,
    /// The account's email as you saw it unmasked (`get_user`): you vouch for it. Needs `auth.read_personal`.
    #[validate(length(min = 1, max = 320))]
    email: String,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    api_keys(state).into_iter().chain(config(state)).chain(scim(state)).collect()
}

/// API key của người khác và tài khoản dịch vụ.
fn api_keys(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list_all, revoke_any) = (state.clone(), state.clone());
    let (account_keys, delete_account) = (state.clone(), state.clone());
    vec![
        Tool::new(
            "list_all_api_keys",
            "List the API keys of every user (never the key itself), newest first; filter by `user_id` or \
             `status`. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListAllApiKeysInput| {
                let state = list_all.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    let page = crate::http::api_keys::list_all(
                        &state,
                        &tenant,
                        &principal,
                        input.user_id,
                        input.status,
                        page,
                    )
                    .await?;
                    Ok::<Page<ManagedApiKeyResponse>, Error>(page)
                }
            },
        )
        .requires(API_KEYS_MANAGE)
        .or_requires(crate::permissions::API_KEYS_APPROVE)
        .read_only(),
        Tool::new(
            "revoke_any_api_key",
            "Revoke the API key of any user: it stops working at once. This cannot be undone.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke_any.clone();
                async move {
                    state.api_keys.revoke_any(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(API_KEYS_MANAGE)
        .destructive(),
        Tool::new(
            "list_service_account_api_keys",
            "List the API keys of a service account (never the key itself), newest first; follow \
             `pagination.next_cursor` for more. A person creates the keys over REST.",
            move |tenant: TenantContext, principal: Principal, input: ServiceAccountKeysInput| {
                let state = account_keys.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    state.service_accounts().get(&tenant, &principal, input.id).await?;
                    let page = state.api_keys.list(&tenant, input.id, &page).await?;
                    Ok::<Page<ApiKeyResponse>, Error>(page.map(ApiKeyResponse::from))
                }
            },
        )
        .requires(SERVICE_ACCOUNTS_READ)
        .read_only(),
        Tool::new(
            "delete_service_account",
            "Delete a service account and revoke all its API keys. This cannot be undone; to only stop it, use \
             `update_service_account` with `disabled: true`.",
            move |tenant: TenantContext, principal: Principal, input: VersionedIdInput| {
                let state = delete_account.clone();
                async move {
                    let expected = input.expected()?;
                    state.service_accounts().delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(SERVICE_ACCOUNTS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}

/// Cấu hình đăng nhập và phân quyền của tenant: OIDC, guardrail, delegation, lời mời.
fn config(state: &Arc<HttpState>) -> Vec<Tool> {
    let (oidc, list_rails, applied, set_rail, remove_rail) =
        (state.clone(), state.clone(), state.clone(), state.clone(), state.clone());
    let (list_delegations, children, revoke_delegation, resend) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "get_oidc_provider",
            "Get one sign-in provider (the client secret is never returned).",
            move |tenant: TenantContext, _principal: Principal, input: IdInput| {
                let state = oidc.clone();
                async move {
                    Ok::<ProviderResponse, Error>(
                        state.oidc.providers.get(&tenant, input.id).await?.into(),
                    )
                }
            },
        )
        .requires(OIDC_READ)
        .read_only(),
        Tool::new(
            "list_guardrails",
            "List the guardrails this tenant set for tenants below it (the most permissions each may use), newest \
             first; follow `pagination.next_cursor` for more.",
            move |_tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = list_rails.clone();
                async move {
                    // Service kiểm permission trước tham số trang (đọc hay quản lý đều đủ), như REST.
                    let page = state.guardrails.list_set(&principal, &input.page()?).await?;
                    Ok::<Page<GuardrailResponse>, Error>(page.map(GuardrailResponse::from))
                }
            },
        )
        .requires(GUARDRAILS_READ)
        .or_requires(GUARDRAILS_MANAGE)
        .read_only(),
        Tool::new(
            "applied_guardrails",
            "Get the guardrails that limit this tenant, and the most permissions anyone here can use.",
            move |_tenant: TenantContext, principal: Principal, _: autoxide_kernel::mcp::NoInput| {
                let state = applied.clone();
                async move {
                    crate::http::guardrails::applied(&state, &principal).await
                }
            },
        )
        .requires(crate::permissions::ROLES_READ)
        .read_only(),
        Tool::new(
            "set_guardrail",
            "Limit a tenant below this one to the given permissions (replaces its guardrail): any other permission \
             is refused there, even for administrators.",
            move |tenant: TenantContext, principal: Principal, input: SetGuardrailInput| {
                let state = set_rail.clone();
                async move {
                    let seen = super::seen(input.version.as_deref());
                    let view = state
                        .guardrails
                        .set(&tenant, &principal, input.tenant_id, input.max_permissions, seen)
                        .await?;
                    Ok::<GuardrailResponse, Error>(view.into())
                }
            },
        )
        .idempotent()
        .requires(GUARDRAILS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "remove_guardrail",
            "Remove the guardrail this tenant set for a tenant below it.",
            move |tenant: TenantContext, principal: Principal, input: RemoveGuardrailInput| {
                let state = remove_rail.clone();
                async move {
                    let seen = super::seen(input.version.as_deref());
                    state.guardrails.remove(&tenant, &principal, input.tenant_id, seen).await?;
                    Ok::<_, Error>(Deleted::new(input.tenant_id))
                }
            },
        )
        .idempotent()
        .requires(GUARDRAILS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "list_delegations",
            "List the delegations (holders of a role of a parent tenant working in a child tenant), newest first; \
             `direction` picks the ones given or received. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, _principal: Principal, input: ListDelegationsInput| {
                let state = list_delegations.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let rows = match input.direction.unwrap_or_default() {
                        Direction::Outgoing => state.delegations.outgoing(&tenant, &page).await?,
                        Direction::Incoming => state.delegations.incoming(&tenant, &page).await?,
                    };
                    Ok::<Page<DelegationResponse>, Error>(rows.map(Into::into))
                }
            },
        )
        .requires(DELEGATIONS_READ)
        .read_only(),
        Tool::new(
            "list_child_tenants",
            "List the tenants below this one (where a delegation can go), in tree order: each tenant right after its \
             parent, `depth` levels below. Only names and states, nothing of their data. Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: super::NaturalPageInput| {
                let state = children.clone();
                async move {
                    // Cùng kiểu tham số trang (`NaturalOrderPageQuery`) và cùng hàm với REST.
                    let page = super::natural_page(input.limit, input.cursor, input.order, input.count);
                    let page =
                        crate::http::delegations::child_tenants(&state, &tenant, &principal, page).await?;
                    Ok::<Page<ChildTenantResponse>, Error>(page)
                }
            },
        )
        .requires(DELEGATIONS_READ)
        .or_requires(DELEGATIONS_MANAGE)
        .read_only(),
        Tool::new(
            "revoke_delegation",
            "Revoke a delegation this tenant gave, or one it received from a parent tenant: its holders lose the access \
             in the child tenant at once.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke_delegation.clone();
                async move {
                    let row = state.delegations.revoke(&tenant, &principal, input.id).await?;
                    Ok::<DelegationResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .requires(DELEGATIONS_MANAGE)
        .destructive(),
        Tool::new(
            "resend_invitation",
            "Send an invitation again with a new link (the old one stops working). Only for a pending invitation \
             at a unit in your scope.",
            move |tenant: TenantContext, principal: Principal, input: ResendInvitationInput| {
                let state = resend.clone();
                async move {
                    principal.may_attempt(&INVITATIONS_MANAGE)?;
                    let language =
                        super::email::mail_language(&state, &tenant, &principal, input.language.as_deref())
                            .await?;
                    let row =
                        state.invitations.resend(&tenant, &principal, input.id, language).await?;
                    Ok::<InvitationResponse, Error>(row.into())
                }
            },
        )
        .open_world()
        .requires(INVITATIONS_MANAGE),
    ]
}

/// SCIM: nhóm do nhà cung cấp danh tính đẩy sang, luật gán role theo nhóm, token.
fn scim(state: &Arc<HttpState>) -> Vec<Tool> {
    let (groups, mappings, create, delete) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    let (approve, tokens, revoke) = (state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "list_scim_groups",
            "List the groups the identity provider pushed over SCIM, with member and mapping counts; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = groups.clone();
                async move {
                    let page =
                        crate::http::scim_admin::list_groups(&state, &tenant, &principal, input.page())
                            .await?;
                    Ok::<Page<ScimGroupSummaryResponse>, Error>(page)
                }
            },
        )
        .requires(SCIM_READ)
        .or_requires(SCIM_MANAGE)
        .read_only(),
        Tool::new(
            "list_scim_group_mappings",
            "List the rules that give the members of a SCIM group a role at a unit, newest first; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = mappings.clone();
                async move {
                    let page =
                        crate::http::scim_admin::list_mappings(&state, &tenant, &principal, input.page())
                            .await?;
                    Ok::<Page<ScimGroupMappingResponse>, Error>(page)
                }
            },
        )
        .requires(SCIM_READ)
        .or_requires(SCIM_MANAGE)
        .read_only(),
        Tool::new(
            "list_scim_tokens",
            "List the SCIM tokens (never the token itself) with the state of their creator, newest first; follow \
             `pagination.next_cursor` for more. A person creates tokens over REST.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = tokens.clone();
                async move {
                    let page =
                        crate::http::scim_admin::list_tokens(&state, &tenant, &principal, input.page())
                            .await?;
                    Ok::<Page<ScimTokenResponse>, Error>(page)
                }
            },
        )
        .requires(SCIM_READ)
        .or_requires(SCIM_MANAGE)
        .read_only(),
        Tool::new(
            "create_scim_group_mapping",
            "Give every member of a SCIM group a role at a unit, now and as members come and go. Members whose \
             voucher could not give the role wait for `approve_scim_group_member`.",
            move |tenant: TenantContext, principal: Principal, input: CreateScimMappingInput| {
                let state = create.clone();
                async move {
                    let made = crate::http::scim_admin::create_mapping(
                        &state,
                        &tenant,
                        &principal,
                        input.group_id,
                        input.org_id,
                        input.role_id,
                    )
                    .await?;
                    Ok::<CreatedScimGroupMappingResponse, Error>(made)
                }
            },
        )
        .requires(SCIM_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "delete_scim_group_mapping",
            "Delete a group mapping rule: members keep no role that only this rule gave.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = delete.clone();
                async move {
                    state.scim.delete_mapping(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(SCIM_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "approve_scim_group_member",
            "Approve a SCIM group member who waits because the one who added them could not give the group's roles: \
             the group's rules then judge them by your rights. You vouch for their email.",
            move |tenant: TenantContext, principal: Principal, input: ApproveScimMemberInput| {
                let state = approve.clone();
                async move {
                    let approved = crate::http::scim_admin::approve_member(
                        &state,
                        &tenant,
                        &principal,
                        input.group_id,
                        input.user_id,
                        &input.email,
                    )
                    .await?;
                    Ok::<ApprovedScimMemberResponse, Error>(approved)
                }
            },
        )
        .idempotent()
        .requires(SCIM_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "revoke_scim_token",
            "Revoke a SCIM token: the identity provider can no longer push users and groups with it.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke.clone();
                async move {
                    state.scim.revoke_token(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(SCIM_MANAGE)
        .destructive(),
    ]
}
