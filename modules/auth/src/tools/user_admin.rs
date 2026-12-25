//! Tool MCP quản trị người dùng của người khác: xem, xoá, đăng xuất khỏi mọi nơi, passkey, tài khoản khẩn cấp, người
//! dùng cuối. Mỗi tool gọi đúng service (hay hàm dùng chung `pub(crate)` trong `http/`) mà endpoint REST cùng tên gọi,
//! với cùng permission. Cố ý không có: đặt mật khẩu, gỡ MFA (cần phiên vừa xác nhận lại), tạo người dùng (đi qua lời
//! mời), view-as.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionedIdInput};
use crate::http::HttpState;
use crate::http::activations::EmergencyAccountResponse;
use crate::http::end_users::{self, EndUserResponse};
use crate::http::passkeys::{PasskeyResponse, check_admin, check_reader};
use crate::http::sessions::end_sessions_of;
use crate::http::users::{UserStatusFilter, describe};
use crate::permissions::{
    END_USERS_MANAGE, END_USERS_READ, PASSKEYS_MANAGE, PASSKEYS_READ, USERS_MANAGE, USERS_READ,
};

/// Which end users to list; paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListEndUsersInput {
    /// Search words: only end users whose email or name has every word as the start of one of its words, ignoring
    /// case and accents. Needs `auth.read_personal`.
    #[validate(length(max = 200))]
    q: Option<String>,
    /// Only `active` or only `disabled` accounts.
    #[schema(inline)]
    status: Option<UserStatusFilter>,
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

/// Changes to an end-user account; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateEndUserInput {
    /// Id of the end-user account.
    id: Uuid,
    /// New display name, 1 to 200 characters.
    name: Option<String>,
    /// `true` disables the account and signs it out everywhere; `false` enables it.
    disabled: Option<bool>,
    /// The version of the account you read (its `updated_at`, the `ETag` of REST). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

/// A user and one passkey of theirs.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserPasskeyInput {
    /// Id of the user.
    id: Uuid,
    /// Id of the passkey, from `list_user_passkeys`.
    passkey_id: Uuid,
}

/// A user, and which page of their passkeys.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserPasskeysInput {
    /// Id of the user.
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

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (get, delete, sessions, emergency) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    let (passkeys, remove_all, remove_one) = (state.clone(), state.clone(), state.clone());
    let (end_list, end_get, end_update, end_delete) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "get_user",
            "Get one user account (email is masked without `auth.read_personal`). Its roles: `get_user_roles`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = get.clone();
                async move {
                    // Như REST: chỉ tài khoản nhân viên, người dùng cuối xem ở `get_end_user`.
                    let user = state
                        .users
                        .get(&tenant, input.id)
                        .await?
                        .filter(|user| user.realm == autoxide_kernel::access::Realm::Staff)
                        .ok_or_else(|| crate::user::user_not_found(input.id))?;
                    describe(&state.users, &tenant, &principal, user).await
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "delete_user",
            "Delete a user account and everything it owns; data other modules keep is deleted shortly after. This \
             cannot be undone: to only stop someone signing in, use `update_user` with `disabled: true`. You need \
             every permission the user has, and a recent sign-in when calling with a session; the last active \
             administrator cannot be deleted.",
            move |tenant: TenantContext, principal: Principal, input: VersionedIdInput| {
                let state = delete.clone();
                async move {
                    crate::http::users::user_admin(&state)
                        .delete_staff(&tenant, &principal, input.id, input.expected()?)
                        .await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        // Như REST: xoá theo yêu cầu của người đó, cả khi khách chỉ đọc.
        .allowed_while_read_only()
        .idempotent()
        .requires(USERS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "end_user_sessions",
            "Sign a user out everywhere: ends all their sessions and app approvals, and their access tokens stop \
             working at once. Their API keys and SCIM tokens stay; to cut those too, disable the account. You need \
             every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = sessions.clone();
                async move {
                    end_sessions_of(&state, &tenant, &principal, input.id).await
                }
            },
        )
        .idempotent()
        .requires(USERS_MANAGE)
        .destructive(),
        Tool::new(
            "list_emergency_accounts",
            "List the break-glass accounts of the tenant (accounts kept for emergencies), newest first; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, _principal: Principal, input: PageInput| {
                let state = emergency.clone();
                async move {
                    // Quyền đã kiểm ở `requires`; tham số trang lỗi báo sau, như REST (quyền trước).
                    let page = state.roles.emergency_page(&tenant, &input.page()?).await?;
                    Ok::<Page<EmergencyAccountResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "list_user_passkeys",
            "List the passkeys (security keys) a user registered, newest first; follow `pagination.next_cursor` for \
             more. No key material. You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: UserPasskeysInput| {
                let state = passkeys.clone();
                async move {
                    // Quyền và người dùng trước tham số trang, như REST.
                    check_reader(&state, &tenant, &principal, input.id).await?;
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let page = state.passkeys.list(&tenant, input.id, &page).await?;
                    Ok::<Page<PasskeyResponse>, Error>(page.map(PasskeyResponse::from))
                }
            },
        )
        .requires(PASSKEYS_READ)
        .or_requires(PASSKEYS_MANAGE)
        .read_only(),
        Tool::new(
            "remove_user_passkeys",
            "Remove every passkey of a user, e.g. after they lost a device. They can still sign in another way, \
             and register new passkeys. You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = remove_all.clone();
                async move {
                    check_admin(&state, &tenant, &principal, input.id).await?;
                    state
                        .passkeys
                        .remove_all_for(&tenant, Actor::from(&principal), input.id)
                        .await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(PASSKEYS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "remove_user_passkey",
            "Remove one passkey of a user (ids from `list_user_passkeys`). You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: UserPasskeyInput| {
                let state = remove_one.clone();
                async move {
                    check_admin(&state, &tenant, &principal, input.id).await?;
                    state
                        .passkeys
                        .remove_for(&tenant, Actor::from(&principal), input.id, input.passkey_id)
                        .await?;
                    Ok::<_, Error>(Deleted::new(input.passkey_id))
                }
            },
        )
        .idempotent()
        .requires(PASSKEYS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "list_end_users",
            "List or search the end-user accounts (customers of the tenant, not staff), newest first; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListEndUsersInput| {
                let state = end_list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    let page =
                        end_users::list(&state, &tenant, &principal, input.q, input.status, page)
                            .await?;
                    Ok::<Page<EndUserResponse>, Error>(page)
                }
            },
        )
        .requires(END_USERS_READ)
        .read_only(),
        Tool::new(
            "get_end_user",
            "Get one end-user account (email is masked without `auth.read_personal`).",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = end_get.clone();
                async move {
                    let (user, _masked) = end_users::get(&state, &tenant, &principal, input.id).await?;
                    Ok::<EndUserResponse, Error>(user)
                }
            },
        )
        .requires(END_USERS_READ)
        .read_only(),
        Tool::new(
            "update_end_user",
            "Rename, disable or enable an end-user account. Disabling signs the end user out everywhere.",
            move |tenant: TenantContext, principal: Principal, input: UpdateEndUserInput| {
                let state = end_update.clone();
                async move {
                    let (user, _masked) = end_users::update(
                        &state,
                        &tenant,
                        &principal,
                        input.id,
                        input.name,
                        input.disabled,
                        super::expected(input.version.as_deref())?,
                    )
                    .await?;
                    Ok::<EndUserResponse, Error>(user)
                }
            },
        )
        .idempotent()
        .requires(END_USERS_MANAGE),
        Tool::new(
            "delete_end_user",
            "Delete an end-user account and everything it owns, when the person asks to have their data deleted; data \
             other modules keep is deleted shortly after. This cannot be undone: to only stop them signing in, use \
             `update_end_user` with `disabled: true`. Needs the permission for the whole tenant and a recent sign-in, \
             which an API key cannot confirm.",
            move |tenant: TenantContext, principal: Principal, input: VersionedIdInput| {
                let state = end_delete.clone();
                async move {
                    crate::http::users::user_admin(&state)
                        .delete_end_user(&tenant, &principal, input.id, input.expected()?)
                        .await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        // Như REST: xoá theo yêu cầu của người đó, cả khi khách chỉ đọc.
        .allowed_while_read_only()
        .idempotent()
        .requires(END_USERS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}
