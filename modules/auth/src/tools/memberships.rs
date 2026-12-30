//! Tool MCP về membership theo nút, và đầu vào của chúng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::{NaturalPageInput, natural_page};
use crate::http::HttpState;
use crate::permissions::{ROLES_MANAGE, USERS_READ};

/// The units a user should work in, with the roles there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetMembershipsInput {
    /// Id of the user.
    pub(super) user_id: Uuid,
    /// Replaces every membership; `[]` removes all.
    #[schema(inline)]
    pub(super) memberships: Vec<MembershipInput>,
    /// The version of the user you read before their memberships (the `updated_at` of `get_user`, or of
    /// `get_service_account`). When given, the change is made only if nobody changed the user or their memberships since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    pub(super) version: Option<String>,
}

/// The roles to give in one unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MembershipInput {
    /// The unit; the id of the tenant is the root.
    pub(super) org_id: Uuid,
    /// Ids of the roles in this unit.
    pub(super) role_ids: Vec<Uuid>,
    /// When the roles here take effect (IP ranges, working hours); `null` for always; left out keeps
    /// what the membership at this unit has (none for a new unit).
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(inline, value_type = Option<crate::role::conditions::Conditions>, nullable)]
    pub(super) conditions: Option<Option<crate::role::conditions::Conditions>>,
    /// Roles of `role_ids` the user is only eligible for (activated when needed).
    #[serde(default)]
    pub(super) eligible_role_ids: Vec<Uuid>,
}

/// Whose memberships to list, and which page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserMembershipsInput {
    /// Id of the user.
    pub(super) user_id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    pub(super) limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    pub(super) cursor: Option<String>,
    /// `asc` (by unit id, the default) or `desc`.
    pub(super) order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    pub(super) count: Option<bool>,
}

/// Which memberships to list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMembershipsInput {
    /// Only memberships on this unit (with `inherited`: also on the units above it).
    pub(super) org_id: Option<Uuid>,
    /// Only memberships with this role.
    pub(super) role_id: Option<Uuid>,
    /// Only the memberships of this user.
    pub(super) user_id: Option<Uuid>,
    /// With `org_id`: also memberships on the units above it.
    #[serde(default)]
    pub(super) inherited: bool,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    pub(super) limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    pub(super) cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    pub(super) order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    pub(super) count: Option<bool>,
}

/// Tool về membership theo nút: cùng service với `/api/v1/auth/memberships`.
pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, set, count) = (state.clone(), state.clone(), state.clone());
    let of_user = state.clone();
    vec![
        Tool::new(
            "get_user_memberships",
            "List the organization units one user works in, with the roles there (one entry per \
             unit, by unit id).",
            move |tenant: TenantContext, principal: Principal, input: UserMembershipsInput| {
                let state = of_user.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST `GET /users/{id}/memberships`.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let user = input.user_id;
                    crate::http::memberships::user_memberships(
                        &state, &tenant, &principal, user, &page,
                    )
                    .await
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "count_memberships",
            "Count the people of every organization unit: `direct` (memberships on the unit) and \
             `total` (on the unit or a unit above it).",
            move |tenant: TenantContext, principal: Principal, input: NaturalPageInput| {
                let state = count.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    crate::http::memberships::member_count_page(&state, &tenant, &principal, &page)
                        .await
                }
            },
        )
        .requires(USERS_READ)
        .read_only(),
        Tool::new(
            "list_memberships",
            "List who works in which organization unit with which role; filter by unit, role or \
             user, and with `inherited` also count memberships on the units above.",
            move |tenant: TenantContext, principal: Principal, input: ListMembershipsInput| {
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
                    let page =
                        state.roles.list_memberships(&tenant, &principal, &filter, &page).await?;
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
                    let expected = super::expected(input.version.as_deref())?;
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
                    let (after, _) = state
                        .roles
                        .replace_memberships(&tenant, &principal, input.user_id, wanted, expected)
                        .await?;
                    // Cùng danh sách `MembershipResponse` như REST `PUT /users/{id}/memberships`.
                    let after =
                        crate::http::memberships::memberships(&state, &tenant, after).await?;
                    Ok::<_, Error>(after)
                }
            },
        )
        .idempotent()
        .requires(ROLES_MANAGE)
        .requires_approval_for_agent(),
    ]
}
