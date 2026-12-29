//! Permission của module `auth`. `weighing_caller()`: lệnh dưới permission đó so mọi quyền của người gọi với quyền nó trao hay
//! với quyền của người bị tác động (`role::covers_all`, `grant_problems`, `require_grantable`), nên agent dùng nó thì người
//! duyệt phải phủ mọi quyền của agent.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const ROLES_READ: Permission = Permission::new(
    "auth.roles.read",
    "See roles, the permissions they grant, and the catalog of every permission.",
);

pub(crate) const ROLES_MANAGE: Permission = Permission::new(
    "auth.roles.manage",
    "Create, change and delete roles, and assign roles to users. Whoever holds this can grant \
     any permission, including to themselves: give it to administrators only.",
)
.weighing_caller();

pub(crate) const USERS_READ: Permission =
    Permission::new("auth.users.read", "See user accounts and the roles assigned to them.")
        .with_risk(Risk::SensitiveData);

pub(crate) const USERS_MANAGE: Permission = Permission::new(
    "auth.users.manage",
    "Create user accounts, rename them, disable or enable them, and set the first password \
     of an account created without one.",
)
.weighing_caller();

pub(crate) const SERVICE_ACCOUNTS_READ: Permission = Permission::new(
    "auth.service_accounts.read",
    "See the service accounts of the tenant (identities that are not people and act only through their API keys) \
     and their API keys, never the secrets.",
)
.with_risk(Risk::Read);

pub(crate) const SERVICE_ACCOUNTS_MANAGE: Permission = Permission::new(
    "auth.service_accounts.manage",
    "Create, rename, disable and delete service accounts, and create API keys for them (only with permissions you \
     have yourself, after confirming it is you). Give them roles with `auth.roles.manage`.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const PASSKEYS_READ: Permission = Permission::new(
    "auth.passkeys.read",
    "See the passkeys of other users (name, when added and last used; never key material).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const PASSKEYS_MANAGE: Permission = Permission::new(
    "auth.passkeys.manage",
    "See and remove the passkeys of other users. Give it only to people who handle account \
     recovery.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const IDENTITY_VERIFICATIONS_READ: Permission = Permission::new(
    "auth.identity_verifications.read",
    "See whether and how the identity of other users (staff and end users) was verified: method, provider and time, \
     never an identification number or a name.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const IDENTITY_VERIFICATIONS_MANAGE: Permission = Permission::new(
    "auth.identity_verifications.manage",
    "Remove identity verifications of other users (staff and end users): their account counts as not verified by \
     that method until they verify again.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const IDENTITY_VERIFICATIONS_VERIFY: Permission = Permission::new(
    "auth.identity_verifications.verify",
    "Record that you compared the identity documents of another user (staff or end user) with the person. Give it only to \
     staff trained to check documents.",
)
.with_risk(Risk::SensitiveData)
.weighing_caller();

pub(crate) const API_KEYS_MANAGE: Permission = Permission::new(
    "auth.api_keys.manage",
    "See the API keys of every user (never their secrets) and revoke any of them, e.g. when a \
     key leaks or its owner leaves. Give it only to administrators.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const API_KEYS_APPROVE: Permission = Permission::new(
    "auth.api_keys.approve",
    "Approve API keys that wait for approval (when the tenant setting \
     `auth.api_keys.require_approval` is on). Keys created by holders of this permission need no \
     approval.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const GUARDRAILS_READ: Permission = Permission::new(
    "auth.guardrails.read",
    "See the guardrails this tenant set for the tenants below it.",
);

pub(crate) const GUARDRAILS_MANAGE: Permission = Permission::new(
    "auth.guardrails.manage",
    "Set the most permissions a tenant below this one can use (a guardrail): no role there, not \
     even its administrators, gets more. Whoever holds this can cut what child tenants can do.",
)
.with_risk(Risk::Destructive);

pub(crate) const END_USERS_READ: Permission = Permission::new(
    "auth.end_users.read",
    "See the end-user accounts of the tenant (email, name, status), never their passwords.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const END_USERS_MANAGE: Permission = Permission::new(
    "auth.end_users.manage",
    "Rename, disable, enable and delete end-user accounts of the tenant.",
);

pub(crate) const INVITATIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "auth.invitations.manage",
    "Invite people by email to work at the organization units in your scope, with roles whose \
     permissions you have; see, resend and revoke those invitations.",
)
.weighing_caller();

pub(crate) const SUPPORT_ACCESS_READ: Permission = Permission::new(
    "auth.support_access.read",
    "See every time platform staff were granted access to this tenant's data, and when they used it.",
);

pub(crate) const SUPPORT_ACCESS_REVOKE: Permission = Permission::new(
    "auth.support_access.revoke",
    "Revoke a platform staff support access to this tenant that is still running (not one \
     granted for a request of a competent authority).",
);

pub(crate) const SUPPORT_GRANT: Permission = Permission::new(
    "auth.support.grant",
    "Platform tenant only: grant platform staff time-limited access to a tenant's data for \
     support, with a reason; see and revoke those grants.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const SUPPORT_REQUEST: Permission = Permission::new(
    "auth.support.request",
    "Platform tenant only: ask a tenant to let you into its data for support, for up to four \
     hours; the tenant approves each request.",
);

pub(crate) const SUPPORT_ACCESS_APPROVE: Permission = Permission::new(
    "auth.support_access.approve",
    "Approve or reject a platform staff request to enter this tenant's data for support (held at \
     the root unit).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const SUPPORT_ACCESS_MANAGE: Permission = Permission::new(
    "auth.support_access.manage",
    "Choose whether platform staff may enter this tenant's data for support: never, only after \
     approving each request, or whenever the platform grants it (held at the root unit).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const VIEW_AS: Permission = Permission::new(
    "auth.view_as",
    "See the workspace exactly as another user sees it, read-only, to check their permissions and \
     screens; never act as them. Not for owners (role `admin` at the root unit); an end user must \
     allow it with a code.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const DELEGATIONS_READ: Permission = Permission::new(
    "auth.delegations.read",
    "See the delegations of this tenant: given to child tenants, and received from parents.",
);

pub(crate) const DELEGATIONS_MANAGE: Permission = Permission::new(
    "auth.delegations.manage",
    "Let holders of one of this tenant's roles work in a child tenant with that role, and \
     revoke it. Whoever holds this extends this tenant's roles to its children.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const OIDC_READ: Permission = Permission::new(
    "auth.oidc.read",
    "See the sign-in providers of the tenant and how they are set up (never their client secrets).",
);

pub(crate) const OIDC_MANAGE: Permission = Permission::new(
    "auth.oidc.manage",
    "Add, change and remove sign-in providers of the tenant (Google, Microsoft, GitHub, OpenID \
     Connect). Whoever holds this decides who can sign in.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const SCIM_READ: Permission = Permission::new(
    "auth.scim.read",
    "See the SCIM tokens (never the token itself), the groups the identity provider pushed and the rules that map \
     them to roles.",
);

pub(crate) const SCIM_MANAGE: Permission = Permission::new(
    "auth.scim.manage",
    "Create and revoke the SCIM tokens the company's identity provider (Entra ID, Okta, Google \
     Workspace) uses to create, change and disable staff accounts, and map its groups to roles. \
     Whoever holds this lets an outside system manage who works here.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

pub(crate) const OAUTH_GRANTS_READ: Permission = Permission::new(
    "auth.oauth_grants.read",
    "See every approval people gave to MCP / OAuth clients (Claude, ChatGPT, IDEs) to act for them.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const OAUTH_GRANTS_MANAGE: Permission = Permission::new(
    "auth.oauth_grants.manage",
    "See every approval people gave to MCP / OAuth clients (Claude, ChatGPT, IDEs) to act for them, and \
     revoke any of them, e.g. when a client misbehaves or a person leaves.",
)
.with_risk(Risk::Destructive)
.weighing_caller();

/// Dữ liệu cá nhân của tài khoản người khác: thiếu quyền này thì email trả về đã che, và không tìm người
/// dùng theo chữ được (chữ tìm khớp cả email). Email của chính mình luôn thấy.
pub(crate) const READ_PERSONAL: Permission = Permission::new(
    "auth.read_personal",
    "See other users' email addresses unmasked, and search users by text (which matches emails).",
);

/// Mọi permission module `auth` khai.
pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ_PERSONAL,
        ROLES_READ,
        ROLES_MANAGE,
        USERS_READ,
        USERS_MANAGE,
        SERVICE_ACCOUNTS_READ,
        SERVICE_ACCOUNTS_MANAGE,
        PASSKEYS_READ,
        PASSKEYS_MANAGE,
        IDENTITY_VERIFICATIONS_READ,
        IDENTITY_VERIFICATIONS_MANAGE,
        IDENTITY_VERIFICATIONS_VERIFY,
        API_KEYS_MANAGE,
        API_KEYS_APPROVE,
        GUARDRAILS_READ,
        GUARDRAILS_MANAGE,
        END_USERS_READ,
        END_USERS_MANAGE,
        DELEGATIONS_READ,
        DELEGATIONS_MANAGE,
        INVITATIONS_MANAGE.permission(),
        SUPPORT_ACCESS_READ,
        SUPPORT_ACCESS_REVOKE,
        SUPPORT_GRANT,
        SUPPORT_REQUEST,
        SUPPORT_ACCESS_APPROVE,
        SUPPORT_ACCESS_MANAGE,
        VIEW_AS,
        OIDC_READ,
        OIDC_MANAGE,
        SCIM_READ,
        SCIM_MANAGE,
        OAUTH_GRANTS_READ,
        OAUTH_GRANTS_MANAGE,
    ]
}
