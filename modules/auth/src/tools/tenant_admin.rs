//! Tool MCP quản trị phía tenant: API key của người khác, xoá tài khoản dịch vụ, nhà cung cấp OIDC, gửi lại lời mời.
//! Mỗi tool gọi đúng service (hay hàm dùng chung `pub(crate)` trong `http/`) mà
//! endpoint REST cùng tên gọi, với cùng permission và cùng cơ chế duyệt. Cố ý không có: tạo API key
//! (trả secret, cần phiên vừa xác nhận lại), duyệt API key, cấp quyền hỗ trợ (trao quyền xuyên tenant,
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
use crate::http::invitations::InvitationResponse;
use crate::http::oidc_providers::ProviderResponse;
use crate::permissions::{
    API_KEYS_MANAGE, INVITATIONS_MANAGE, OIDC_READ, SERVICE_ACCOUNTS_MANAGE, SERVICE_ACCOUNTS_READ,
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

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    api_keys(state).into_iter().chain(config(state)).collect()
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

/// Cấu hình đăng nhập và phân quyền của tenant: OIDC, lời mời.
fn config(state: &Arc<HttpState>) -> Vec<Tool> {
    let (oidc, resend) = (state.clone(), state.clone());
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
