//! Tool MCP của phép người dùng trao cho client MCP / OAuth: cùng hàm với `GET /api/v1/auth/oauth-grants` và
//! `DELETE /api/v1/auth/oauth-grants/{id}`, cùng permission. Thu hồi chỉ chạy trong phiên đăng nhập bằng mật khẩu
//! (service kiểm, như REST), nên API key và client OAuth không thấy tool đó.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;

use super::IdInput;
use crate::http::HttpState;
use crate::http::oauth::{list_all_grants, revoke_any_grant};
use crate::oauth::GrantView;
use crate::permissions::{OAUTH_GRANTS_MANAGE, OAUTH_GRANTS_READ};

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, revoke) = (state.clone(), state.clone());
    vec![
        Tool::new(
            "list_oauth_grants",
            "List every approval people of the tenant gave to MCP / OAuth clients, newest first, including revoked \
             and expired ones; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = list.clone();
                async move {
                    let page = list_all_grants(&state, &tenant, &principal, input.page()).await?;
                    Ok::<Page<GrantView>, Error>(page)
                }
            },
        )
        .requires(OAUTH_GRANTS_READ)
        .or_requires(OAUTH_GRANTS_MANAGE)
        .read_only(),
        Tool::new(
            "revoke_oauth_grant",
            "Revoke an approval given to an MCP / OAuth client: its tokens stop working at once. For another person's \
             approval you need every permission they have. Needs a password session. Safe to repeat.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke.clone();
                async move {
                    let revoked = revoke_any_grant(&state, &tenant, &principal, input.id).await?;
                    Ok::<GrantView, Error>(revoked)
                }
            },
        )
        .idempotent()
        .requires(OAUTH_GRANTS_MANAGE)
        .not_for_api_keys()
        .destructive(),
    ]
}
