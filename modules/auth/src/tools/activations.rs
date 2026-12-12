//! Tool MCP của nâng quyền đúng lúc và tài khoản khẩn cấp: cùng service, permission và cơ chế duyệt với
//! `/api/v1/auth/me/role-activations`, `/api/v1/auth/role-activations` và `/api/v1/auth/users/{id}/emergency`.
//! Kích hoạt, kết thúc sớm và đánh dấu khẩn cấp chỉ chạy trong phiên đăng nhập bằng mật khẩu (service kiểm, như REST):
//! API key và client OAuth không thấy các tool đó (`not_for_api_keys`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::IdInput;
use crate::http::HttpState;
use crate::http::activations::ActivationResponse;
use crate::permissions::{USERS_MANAGE, USERS_READ};
use crate::role::activation::ActivationInput;

/// An eligible role to activate.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActivateRoleInput {
    /// A role you are eligible for (`eligible_role_ids` of your memberships).
    role_id: Uuid,
    /// The unit of that eligible membership.
    org_id: Uuid,
    /// Why you need it now, 10 to 500 characters (kept for audit).
    reason: String,
    /// For how long, in minutes, at most the role's `max_minutes`.
    minutes: i32,
}

/// Which role activations of the tenant to list; paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListActivationsInput {
    /// Only the activations of this user.
    user_id: Option<Uuid>,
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

/// The emergency mark of an account after the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmergencyMarkResponse {
    /// Id of the user.
    user_id: Uuid,
    /// `true`: the account is now an emergency (break-glass) account; `false`: it no longer is.
    emergency: bool,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (activate, mine, one, end) = (state.clone(), state.clone(), state.clone(), state.clone());
    let (all, mark, unmark) = (state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "activate_role",
            "Activate a role you are eligible for, for `minutes`, with a reason. Needs a password session and a \
             recent confirmation of who you are. When the role requires approval, the activation waits (`pending`) \
             until another person approves `approval_id`.",
            move |tenant: TenantContext, principal: Principal, input: ActivateRoleInput| {
                let state = activate.clone();
                async move {
                    let input = ActivationInput {
                        role_id: input.role_id,
                        org_id: input.org_id,
                        reason: input.reason,
                        minutes: input.minutes,
                    };
                    let row = state.roles.activate(&tenant, &principal, input).await?;
                    Ok::<ActivationResponse, Error>(row.into())
                }
            },
        )
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "list_my_role_activations",
            "List your role activations, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = mine.clone();
                async move {
                    let page = input.page()?;
                    let page =
                        state.roles.activations_page(&tenant, Some(principal.user_id()), &page).await?;
                    Ok::<Page<ActivationResponse>, Error>(page.map(ActivationResponse::from))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_my_role_activation",
            "Get one of your role activations.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = one.clone();
                async move {
                    let row = state.roles.my_activation(&tenant, principal.user_id(), input.id).await?;
                    Ok::<ActivationResponse, Error>(row.into())
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "end_my_role_activation",
            "End one of your role activations early (a pending one is cancelled). Ending one already over changes \
             nothing. Needs a password session.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = end.clone();
                async move {
                    crate::access::require_session(&principal)?;
                    let row = state.roles.end_activation(&tenant, &principal, input.id).await?;
                    Ok::<ActivationResponse, Error>(row.into())
                }
            },
        )
        .idempotent()
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "list_role_activations",
            "List the role activations of the whole tenant (with their reasons), newest first; `user_id` narrows to \
             one user. Needs `auth.users.read` over the whole tenant. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListActivationsInput| {
                let state = all.clone();
                async move {
                    // Như REST: lần kích hoạt của cả khách (kèm lý do) chỉ cho người đọc được người dùng ở cả khách.
                    principal.require_at_root(&USERS_READ)?;
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let page = state.roles.activations_page(&tenant, input.user_id, &page).await?;
                    Ok::<Page<ActivationResponse>, Error>(page.map(ActivationResponse::from))
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "mark_emergency_account",
            "Mark an account as an emergency (break-glass) account: every sign-in of it is then reported to every \
             administrator. The account must hold the built-in `admin` role at the root unit. You need every \
             permission, a password session and a recent confirmation of who you are.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = mark.clone();
                async move {
                    principal.require(&USERS_MANAGE)?;
                    state.roles.set_emergency(&tenant, &principal, input.id, true).await?;
                    Ok::<_, Error>(EmergencyMarkResponse { user_id: input.id, emergency: true })
                }
            },
        )
        .idempotent()
        .requires(USERS_MANAGE)
        .not_for_api_keys()
        .requires_approval_for_agent(),
        Tool::new(
            "unmark_emergency_account",
            "Remove the emergency mark of an account. Same rules as `mark_emergency_account`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = unmark.clone();
                async move {
                    principal.require(&USERS_MANAGE)?;
                    state.roles.set_emergency(&tenant, &principal, input.id, false).await?;
                    Ok::<_, Error>(EmergencyMarkResponse { user_id: input.id, emergency: false })
                }
            },
        )
        .idempotent()
        .requires(USERS_MANAGE)
        .not_for_api_keys()
        .requires_approval_for_agent(),
    ]
}
