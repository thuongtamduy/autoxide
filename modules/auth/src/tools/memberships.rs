//! Đầu vào của các tool membership.

use autoxide_kernel::http::{Schema, Validate};
use serde::Deserialize;
use uuid::Uuid;

/// The units a user should work in, with the roles there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetMembershipsInput {
    /// Id of the user.
    pub(super) user_id: Uuid,
    /// Replaces every membership; `[]` removes all.
    #[schema(inline)]
    pub(super) memberships: Vec<MembershipInput>,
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
