//! Role: một nhóm permission đặt tên, gán cho người dùng. Người dùng có hợp các
//! permission của mọi role của mình.

pub(crate) mod conditions;
pub(crate) mod entity;
pub(crate) mod labels;
pub(crate) use service::{activation, emergency};
pub(crate) mod service;

pub(crate) use service::{
    AdminRoleSeed, MEMBERS_LIMIT, MORE_THAN_YOU_HAVE, MemberCount, MemberCounter, Membership,
    MembershipFilter, MembershipRow, MembershipWrite, Reach, Role, RoleInput, RoleRules,
    RoleService, ScimLink, ScimTarget, active_admin_ids, add_roles, count_active_admins,
    count_active_admins_unlocked, covers_all, covers_at_root, forget_scim_grants, grant_admin,
    grant_problems, grantable, has_membership, has_second_factor_condition, held_problems,
    holds_any_role, holds_mfa_role, last_admin, lasting_principal_on, lock_admin_roles,
    locked_role_grants, member_reference, passkey_required, passkey_required_error,
    passkey_required_on, refuse_grants, require_grantable, require_held_covered, role_beyond_you,
    role_by_name, role_grants, roles_blocked_by_mfa, target_has_more_permissions,
};
