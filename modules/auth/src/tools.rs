//! Tool MCP của module `auth`: thông tin người gọi, danh mục permission, và
//! quản lý người dùng. Mỗi tool gọi đúng service mà endpoint REST tương ứng gọi, với
//! cùng permission — tool không làm được gì hơn REST.

mod activations;
mod email;
mod identity_verification;
mod invitations;
mod memberships;
mod oauth_grants;
mod phone;
mod service_accounts;
mod tenant_admin;
mod user_admin;
use memberships::{ListMembershipsInput, SetMembershipsInput, UserMembershipsInput};

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::HttpState;
use crate::http::api_keys::{ApiKeyResponse, CreateApiKeyRequest, CreatedApiKeyResponse};
use crate::http::roles::{PermissionResponse, RoleRequest, RoleResponse};
use crate::http::session::MeResponse;
use crate::http::users::{UserInclude, UserResponse, UserStatusFilter, describe};
use crate::permissions::{ROLES_MANAGE, ROLES_READ, USERS_MANAGE, USERS_READ};
use crate::role::RoleInput;
use crate::user::UserChanges;

/// Changes to a user account; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUserInput {
    /// Id of the user.
    id: Uuid,
    /// New display name, 1 to 200 characters.
    name: Option<String>,
    /// `true` disables the account and signs it out everywhere; `false` enables it.
    disabled: Option<bool>,
}

/// Which users to list; paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListUsersInput {
    /// Search words: only users whose email or name has every word as the start of one of its words, ignoring case
    /// and accents (`ada` finds `Ada Lovelace` and `ada@example.com`). Best matches first (the words as whole words in the order typed, then as word starts in that order, then in any order), then by `order` within each group.
    #[validate(length(max = 200))]
    search: Option<String>,
    /// Only `active` or only `disabled` accounts.
    #[schema(inline)]
    status: Option<UserStatusFilter>,
    /// `roles`: add each user's roles (`roles` in each item), in the same call.
    #[schema(inline)]
    include: Option<UserInclude>,
    /// Maximum number of users to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// A user, and which page of their roles.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserRolesInput {
    /// Id of the user.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by name, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which page of a list in a natural order (name, unit).
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NaturalPageInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (the list's natural order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

// Cùng kiểu tham số trang với REST (`NaturalOrderPageQuery`, mặc định `asc`), nên kiểm và lỗi giống hệt.
fn natural_page(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<autoxide_kernel::pagination::PageRequest, Error> {
    autoxide_kernel::pagination::PageRequest::try_from(
        autoxide_kernel::pagination::NaturalOrderPageQuery::new(
            limit.map(|limit| limit.to_string()),
            cursor,
            order,
        )
        .with_count(count.unwrap_or(false)),
    )
}

/// An API key to replace, and how.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RotateApiKeyInput {
    /// Id of the key to replace.
    id: Uuid,
    /// Hours the old key keeps working, 0 to 72 (24 by default); 0 stops it at once.
    overlap_hours: Option<u32>,
    /// When the new key stops working (RFC 3339); omit for the longest lifetime allowed.
    expires_at: Option<Timestamp>,
    /// Your current password, or give `totp_code` or `reauth_token` instead.
    #[serde(default)]
    current_password: String,
    /// A code from your authenticator app, instead of the password.
    totp_code: Option<String>,
    /// A confirmation token from `POST /api/v1/auth/me/reauth`, instead of the password.
    reauth_token: Option<String>,
}

impl From<RotateApiKeyInput> for crate::api_key::Rotation {
    fn from(input: RotateApiKeyInput) -> Self {
        use crate::api_key::Reauth;
        crate::api_key::Rotation {
            overlap_hours: input
                .overlap_hours
                .unwrap_or(crate::http::api_key_rotation::DEFAULT_OVERLAP_HOURS),
            expires_at: input.expires_at,
            current_password: input.current_password,
            second_factor: input
                .reauth_token
                .map(Reauth::Token)
                .or(input.totp_code.map(Reauth::Totp)),
        }
    }
}

/// A role or user to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdInput {
    /// The id.
    id: Uuid,
}

/// The full new content of a role.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplaceRoleInput {
    /// Id of the role.
    id: Uuid,
    /// Unique. Lowercase letters, digits, `_` and `-`, starting with a letter.
    name: String,
    /// What the role is for.
    #[serde(default)]
    description: String,
    /// Every permission the role grants for the whole tenant (replaces the old list); see
    /// `list_permissions`.
    #[serde(default)]
    permissions: Vec<String>,
    /// Permissions granted with a scope in the organization tree; each permission is listed once.
    #[serde(default)]
    #[schema(inline)]
    grants: Vec<crate::http::roles::RoleGrant>,
    /// Permissions the role denies. A denied permission wins over every grant: no other role of
    /// the user, not even the built-in `admin` role, gives it back. A role either grants or
    /// denies a permission, not both.
    #[serde(default)]
    denies: Vec<String>,
    /// `true`: the role's permissions work only for accounts with two-step sign-in.
    #[serde(default)]
    requires_mfa: bool,
}

/// The complete list of roles a user should have.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetUserRolesInput {
    /// Id of the user.
    user_id: Uuid,
    /// Ids of the roles. Replaces every role the user had; `[]` removes all.
    #[validate(length(max = 100))]
    role_ids: Vec<Uuid>,
}

/// Changes to a sign-in provider; fields left out stay as they are, `null` clears.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateOidcProviderInput {
    /// Id of the provider.
    id: Uuid,
    /// Display name shown on the sign-in button.
    name: Option<String>,
    /// Issuer address; `null` resets it to the default of the kind.
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(value_type = Option<String>, nullable)]
    issuer: Option<Option<String>>,
    /// OAuth client id registered at the provider.
    client_id: Option<String>,
    /// A new client secret (write-only).
    client_secret: Option<String>,
    /// Space-separated scopes.
    scopes: Option<String>,
    /// Pages of the interface the provider may send the browser back to (replaces the list).
    redirect_uris: Option<Vec<String>>,
    /// Only emails at these domains may sign in; `null`: any.
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(value_type = Option<Vec<String>>, nullable)]
    allowed_email_domains: Option<Option<Vec<String>>>,
    /// `true` to let a first sign-in through this provider create an account.
    allow_signup: Option<bool>,
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(value_type = Option<Uuid>, nullable)]
    /// Organization a new account joins; send `null` to clear it.
    default_org_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(value_type = Option<Uuid>, nullable)]
    /// Role a new account gets; send `null` to clear it.
    default_role_id: Option<Option<Uuid>>,
    /// `true` to allow signing in through this provider.
    enabled: Option<bool>,
}

/// The result of revoking an API key.
#[derive(Debug, serde::Serialize, Schema)]
struct Revoked {
    /// Id of the revoked key.
    revoked: Uuid,
}

pub(crate) fn all(state: &Arc<HttpState>) -> Vec<Tool> {
    let mut tools = users(state);
    tools.extend(oidc(state));
    tools.extend(memberships(state));
    tools.extend(roles(state));
    tools.extend(api_keys(state));
    tools.extend(invitations::tools(state));
    tools.extend(service_accounts::tools(state));
    tools.extend(user_admin::tools(state));
    tools.extend(tenant_admin::tools(state));
    tools.extend(activations::tools(state));
    tools.extend(email::tools(state));
    tools.extend(oauth_grants::tools(state));
    tools.extend(phone::tools(state));
    tools.extend(identity_verification::tools(state));
    tools
}

/// Tool về role: cùng service và permission với `/api/v1/auth/roles` và
/// `/api/v1/auth/users/{id}/roles`.
fn roles(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, get, create, replace, delete, of_user, set) = (
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
    );
    let count = state.clone();
    vec![
        Tool::new(
            "count_role_members",
            "Count the people holding each role (at any unit, each person once).",
            move |tenant: TenantContext, _: Principal, input: PageInput| {
                let state = count.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let counts = state.roles.role_member_counts_page(&tenant, &input.page()?).await?;
                    Ok::<Page<crate::http::roles::RoleCountResponse>, Error>(counts.map(Into::into))
                }
            },
        )
        .requires(ROLES_READ)
        .read_only(),
        Tool::new(
            "list_roles",
            "List roles with the permissions they grant; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, _: Principal, input: PageInput| {
                let state = list.clone();
                async move {
                    let page = state.roles.list(&tenant, &input.page()?).await?;
                    Ok::<Page<RoleResponse>, Error>(page.map(RoleResponse::from))
                }
            },
        )
        .requires(ROLES_READ)
        .read_only(),
        Tool::new(
            "get_role",
            "Get one role.",
            move |tenant: TenantContext, _: Principal, input: IdInput| {
                let state = get.clone();
                async move {
                    Ok::<_, Error>(RoleResponse::from(state.roles.get(&tenant, input.id).await?))
                }
            },
        )
        .requires(ROLES_READ)
        .read_only(),
        Tool::new(
            "create_role",
            "Create a role that grants the listed permissions (see `list_permissions`).",
            move |tenant: TenantContext, principal: Principal, input: RoleRequest| {
                let state = create.clone();
                async move {
                    let role =
                        state.roles.create(&tenant, Actor::from(&principal), input.into()).await?;
                    Ok::<_, Error>(RoleResponse::saved(role, &state.roles, autoxide_kernel::mcp::language()))
                }
            },
        )
        .requires(ROLES_MANAGE),
        Tool::new(
            "replace_role",
            "Replace the name, description and permissions of a role. You cannot add, widen, \
             unban, remove, narrow or ban a permission you do not have as widely \
             (`auth.permission_beyond_you`), nor turn \
             off `requires_mfa` of a role you could not give (`auth.role_beyond_you`). The built-in \
             `admin` role only changes `requires_mfa`.",
            move |tenant: TenantContext, principal: Principal, input: ReplaceRoleInput| {
                let state = replace.clone();
                async move {
                    let role = RoleInput {
                        requires_mfa: input.requires_mfa,
                        name: input.name,
                        description: input.description,
                        permissions: input.permissions,
                        grants: input
                            .grants
                            .into_iter()
                            .map(|grant| (grant.permission, grant.scope))
                            .collect(),
                        denies: input.denies,
                    };
                    let role =
                        state.roles.update_as(&tenant, &principal, input.id, role, None).await?;
                    Ok::<_, Error>(RoleResponse::saved(role, &state.roles, autoxide_kernel::mcp::language()))
                }
            },
        )
        .idempotent()
        .requires(ROLES_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "delete_role",
            "Delete a role; users who had it lose its permissions. You can only delete a role you \
             could take away: you have its permissions as widely, and every permission it bans \
             (`auth.role_beyond_you`). The built-in `admin` role cannot be deleted.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = delete.clone();
                async move {
                    state.roles.delete_as(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(ROLES_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "get_user_roles",
            "List the roles of a user (`id` is the user's id), by name; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, _: Principal, input: UserRolesInput| {
                let state = of_user.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let roles = state.roles.user_roles_page(&tenant, input.id, &page).await?;
                    Ok::<Page<RoleResponse>, Error>(roles.map(RoleResponse::from))
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "set_user_roles",
            "Replace every role of a user with `role_ids`. You can only give or take away roles \
             whose permissions you have yourself, as widely, and only take away a role whose \
             banned permissions you all have (`auth.role_beyond_you`). The last administrator \
             cannot lose the `admin` role.",
            move |tenant: TenantContext, principal: Principal, input: SetUserRolesInput| {
                let state = set.clone();
                async move {
                    let roles = state.roles.set_user_roles_as(
                        &tenant,
                        &principal,
                        input.user_id,
                        input.role_ids,
                    );
                    Ok::<_, Error>(roles_response(roles.await?))
                }
            },
        )
        .idempotent()
        .requires(ROLES_MANAGE)
        .requires_approval_for_agent(),
    ]
}

/// Tool về API key của chính người gọi: cùng service với `/api/v1/auth/api-keys`.
fn api_keys(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, create, revoke) = (state.clone(), state.clone(), state.clone());
    let rotate = state.clone();
    vec![
        Tool::new(
            "list_api_keys",
            "List your API keys (never their secrets); called with an API key, only that key; with an \
             OAuth token, none. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = list.clone();
                async move {
                    let page =
                        state.api_keys.list_own(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<ApiKeyResponse>, Error>(page.map(ApiKeyResponse::from))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "create_api_key",
            "Create an API key that acts as you, limited to the listed permissions. Needs your \
             current password and a password session: an API key cannot create keys. The \
             result carries the key, shown only once.",
            move |tenant: TenantContext, principal: Principal, input: CreateApiKeyRequest| {
                let state = create.clone();
                async move {
                    let created = state.api_keys.create(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(CreatedApiKeyResponse::from(created))
                }
            },
        )
        .for_any_signed_in()
        .not_for_api_keys()
        .returns_secret(),
        Tool::new(
            "rotate_api_key",
            "Replace one of your API keys with a new one that has the same name, permissions, \
             unit, allowed addresses and kind. The old key keeps working for `overlap_hours` \
             (24 by default) so programs can switch. Needs your current password and a password \
             session. The result carries the new key, shown only once.",
            move |tenant: TenantContext, principal: Principal, input: RotateApiKeyInput| {
                let state = rotate.clone();
                async move {
                    let created =
                        state.api_keys.rotate(&tenant, &principal, input.id, input.into()).await?;
                    Ok::<_, Error>(CreatedApiKeyResponse::from(created))
                }
            },
        )
        .for_any_signed_in()
        .not_for_api_keys()
        .returns_secret(),
        Tool::new(
            "revoke_api_key",
            "Revoke one of your API keys; it stops working at once. Called with an API key, only that \
             same key can be revoked; an OAuth token revokes none.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke.clone();
                async move {
                    state.api_keys.revoke(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Revoked { revoked: input.id })
                }
            },
        )
        .idempotent()
        .for_any_signed_in()
        .destructive(),
    ]
}

fn roles_response(roles: Vec<crate::role::Role>) -> Vec<RoleResponse> {
    roles.into_iter().map(RoleResponse::from).collect()
}

/// Tool về người dùng: cùng service và permission với `/api/v1/auth/me` và
/// `/api/v1/auth/users`.
fn users(state: &Arc<HttpState>) -> Vec<Tool> {
    let (me, catalog, list, update) = (state.clone(), state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "whoami",
            "Get the calling user (id, email, name) and the permissions they hold. Start here to \
             learn what you may do.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let state = me.clone();
                async move { MeResponse::load(&state, &tenant, &principal).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_permissions",
            "List every permission that roles can grant, with what each allows, by name; follow \
             `pagination.next_cursor` for more.",
            move |_tenant: TenantContext, _: Principal, input: NaturalPageInput| {
                let state = catalog.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    PermissionResponse::page(
                        &state.roles,
                        autoxide_kernel::mcp::language(),
                        &page,
                    )
                }
            },
        )
        .requires(ROLES_READ)
        .read_only(),
        Tool::new(
            "list_users",
            "List user accounts, newest first; `search` finds users by email or name, `status` keeps active or \
             disabled ones, `include: \"roles\"` adds each user's roles. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListUsersInput| {
                let state = list.clone();
                async move {
                    // Cùng hàm với REST `GET /users`.
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let search = input.search.as_deref();
                    let page = crate::http::users::list(
                        &state,
                        &tenant,
                        &principal,
                        search,
                        input.status,
                        input.include,
                        &page,
                    )
                    .await?;
                    Ok::<Page<UserResponse>, Error>(page)
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "update_user",
            "Rename, disable or enable a user account. Disabling signs the user out \
             everywhere; the last active administrator cannot be disabled.",
            move |tenant: TenantContext, principal: Principal, input: UpdateUserInput| {
                let state = update.clone();
                async move {
                    // Cùng hàm service với REST (mọi chốt phân quyền ở đó).
                    let changes = UserChanges {
                        name: input.name,
                        disabled: input.disabled,
                        ..Default::default()
                    };
                    let user = crate::http::users::user_admin(&state)
                        .update_staff(&tenant, &principal, input.id, changes, None)
                        .await?;
                    describe(&state.users, &tenant, &principal, user).await
                }
            },
        )
        .idempotent()
        .requires(USERS_MANAGE),
    ]
}

#[cfg(test)]
mod activation_tools_tests;
#[cfg(test)]
pub(crate) mod admin_tests;
#[cfg(test)]
mod read_tools_tests;
#[cfg(test)]
mod tests;

/// Tool về nhà cung cấp đăng nhập: cùng service và permission với
/// `/api/v1/auth/oidc-providers` và `/api/v1/auth/me/identities`. Luồng đăng nhập không có tool:
/// nó cần trình duyệt, còn MCP xác thực bằng API key.
fn oidc(state: &Arc<HttpState>) -> Vec<Tool> {
    use crate::http::oidc::{IdentityResponse, ProviderRequest, ProviderResponse};
    use crate::permissions::{OIDC_MANAGE, OIDC_READ};
    let (list, create, update, delete, mine) =
        (state.clone(), state.clone(), state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "list_oidc_providers",
            "List the sign-in providers (Google, Microsoft, GitHub, OpenID Connect) of this \
             tenant, with disabled ones; client secrets are never shown.",
            move |tenant: TenantContext, _: Principal, input: PageInput| {
                let state = list.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let rows = state.oidc.providers.page(&tenant, false, &input.page()?).await?;
                    Ok::<Page<ProviderResponse>, Error>(rows.map(Into::into))
                }
            },
        )
        .requires(OIDC_READ)
        .read_only(),
        Tool::new(
            "create_oidc_provider",
            "Add a sign-in provider to this tenant; register the application at the provider \
             first. The client secret is stored encrypted and never shown again. A default role \
             must be one you could give yourself (`auth.role_beyond_you`).",
            move |tenant: TenantContext, principal: Principal, input: ProviderRequest| {
                let state = create.clone();
                async move {
                    let oidc = &state.oidc;
                    let row = oidc
                        .providers
                        .create(&tenant, &principal, &oidc.client, input.into_new())
                        .await?;
                    Ok::<_, Error>(ProviderResponse::from(row))
                }
            },
        )
        .requires(OIDC_MANAGE),
        Tool::new(
            "update_oidc_provider",
            "Change a sign-in provider of this tenant (name, issuer, client, redirect pages, \
             allowed email domains, sign-up, default role, enabled). Its default role must be one \
             you could give yourself (`auth.role_beyond_you`).",
            move |tenant: TenantContext, principal: Principal, input: UpdateOidcProviderInput| {
                let state = update.clone();
                async move {
                    let oidc = &state.oidc;
                    let changes = crate::oidc::provider::ProviderChanges {
                        name: input.name,
                        issuer: input.issuer,
                        client_id: input.client_id,
                        client_secret: input.client_secret,
                        scopes: input.scopes,
                        redirect_uris: input.redirect_uris,
                        allowed_email_domains: input.allowed_email_domains,
                        allow_signup: input.allow_signup,
                        default_org_id: input.default_org_id,
                        default_role_id: input.default_role_id,
                        enabled: input.enabled,
                    };
                    let row = oidc
                        .providers
                        .update(&tenant, &principal, &oidc.client, input.id, changes)
                        .await?;
                    Ok::<_, Error>(ProviderResponse::from(row))
                }
            },
        )
        .idempotent()
        .requires(OIDC_MANAGE),
        Tool::new(
            "delete_oidc_provider",
            "Remove a sign-in provider from this tenant, with every account link to it.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = delete.clone();
                async move {
                    state.oidc.providers.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(OIDC_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "list_my_identities",
            "List the outside sign-ins (Google, Microsoft, GitHub…) linked to your own account.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = mine.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = input.page()?;
                    let linked = state.oidc.identities(&tenant, principal.user_id(), &page).await?;
                    Ok::<Page<IdentityResponse>, Error>(linked.map(Into::into))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}

/// Tool về membership theo nút: cùng service với `/api/v1/auth/memberships`.
fn memberships(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, set, count) = (state.clone(), state.clone(), state.clone());
    let of_user = state.clone();
    vec![
        Tool::new(
            "get_user_memberships",
            "List the organization units one user works in, with the roles there (one entry per \
             unit, by unit id).",
            move |tenant: TenantContext, _: Principal, input: UserMembershipsInput| {
                let state = of_user.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST `GET /users/{id}/memberships`.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let list = state.roles.memberships_page(&tenant, input.user_id, &page).await?;
                    crate::http::memberships::membership_page(&state, &tenant, list).await
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "count_memberships",
            "Count the people of every organization unit: `direct` (memberships on the unit) and \
             `total` (on the unit or a unit above it).",
            move |tenant: TenantContext, _: Principal, input: NaturalPageInput| {
                let state = count.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    crate::http::memberships::member_count_page(&state, &tenant, &page).await
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "list_memberships",
            "List who works in which organization unit with which role; filter by unit, role or \
             user, and with `inherited` also count memberships on the units above.",
            move |tenant: TenantContext, _: Principal, input: ListMembershipsInput| {
                let state = list.clone();
                async move {
                    let filter = crate::role::MembershipFilter {
                        org_id: input.org_id,
                        role_id: input.role_id,
                        user_id: input.user_id,
                        inherited: input.inherited,
                    };
                    let page = autoxide_kernel::mcp::PageInput::new(
                        input.limit,
                        input.cursor,
                        input.order,
                    )
                    .with_count(input.count.unwrap_or(false))
                    .page()?;
                    let page = state.roles.list_memberships(&tenant, &filter, &page).await?;
                    Ok::<_, Error>(page.map(crate::http::memberships::MembershipRowResponse::from))
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "set_memberships",
            "Replace every organization unit a user works in and the roles there. You can only \
             give or take away roles whose permissions you have as widely, in units you work in, \
             and only take away a role whose banned permissions you all have; otherwise the call \
             is refused with `auth.role_beyond_you` (its `errors` name a role you tried to give).",
            move |tenant: TenantContext, principal: Principal, input: SetMembershipsInput| {
                let state = set.clone();
                async move {
                    let wanted = input
                        .memberships
                        .into_iter()
                        .map(|entry| crate::role::MembershipWrite {
                            org_id: entry.org_id,
                            role_ids: entry.role_ids,
                            conditions: entry.conditions.map(Option::unwrap_or_default),
                            eligible: entry.eligible_role_ids,
                        })
                        .collect();
                    let after = state
                        .roles
                        .set_conditional_memberships(&tenant, &principal, input.user_id, wanted)
                        .await?;
                    // Cùng danh sách `MembershipResponse` như REST `PUT /users/{id}/memberships`.
                    let after =
                        crate::http::memberships::memberships(&state, &tenant, after).await?;
                    Ok::<_, Error>(after.data)
                }
            },
        )
        .idempotent()
        .requires(ROLES_MANAGE)
        .requires_approval_for_agent(),
    ]
}
