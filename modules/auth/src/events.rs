//! Event module `auth` phát. Mọi event có cùng hình dạng `{"before": …, "after": …}`
//! (trường nào không có thì bỏ): audit log lấy "trước / sau" từ đó.
//!
//! Không bao giờ đặt mật khẩu, hash, secret TOTP, token hay API key vào event.
//!
//! Mỗi event có kiểu payload riêng (`EventInfo::of`): schema của nó là hợp đồng với bên nhận
//! (`docs/events.json`). Ảnh chụp một loại bản ghi (người dùng, role, API key…) là một kiểu
//! `…Snapshot` dùng chung, bọc trong `Change<…>` của kernel; event có hình dạng riêng thì có struct
//! riêng với `before` / `after` đúng kiểu. JSON trên dây giữ y như khi còn dựng bằng `json!`:
//! `Option` không `skip` vẫn ghi `null`, `Option` có `skip` thì vắng khoá.

use autoxide_kernel::event::{Event, EventInfo};

/// Khai một event: hằng `EventInfo` (cho `Manifest::events`) từ kiểu payload của nó (`accounts`, `access`). `+ personal`:
/// payload mang email (dữ liệu cá nhân) — webhook chỉ nhận khi người tạo có `auth.read_personal` (`EventInfo::personal`).
/// `hashed [..]`: trường chỉ lưu dạng băm ở bản sao bền (audit) — `EventInfo::hashed`.
macro_rules! events {
    ($($info:ident, $kind:ident, $scope:ident $(+ $personal:ident)? $(hashed $hashed:expr)?, $name:literal, $description:literal;)*) => {
        $(
            pub(crate) const $info: EventInfo = EventInfo::of::<$kind>($description)
                .$scope()$(.$personal(crate::permissions::READ_PERSONAL))?$(.hashed($hashed))?;

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        /// Mọi event module `auth` phát.
        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$($info),*]
        }
    };
}

events! {
    USER_CREATED, UserCreated, about_tenant + personal, "auth.user_created", "A user account was created.";
    USER_UPDATED, UserUpdated, about_tenant + personal, "auth.user_updated", "A user account was renamed, disabled or enabled.";
    ACCESS_REVOKED, AccessRevoked, about_tenant, "auth.access_revoked", "Every way into a user account was cut (locked out, recovered by email, all sessions revoked with a password change, disabled or deleted); `after.user_id` is its id, `after.reason` one of `locked_out`, `recovered`, `sessions_revoked`, `disabled`, `deleted`. Modules stop what the account set up to act on its behalf until a person checks it.";
    SERVICE_ACCOUNT_CREATED, ServiceAccountCreated, about_tenant, "auth.service_account_created", "A service account was created (`after.name`): an identity that is not a person and acts only through its API keys.";
    SERVICE_ACCOUNT_UPDATED, ServiceAccountUpdated, about_tenant, "auth.service_account_updated", "A service account was renamed, disabled or enabled; disabling revoked all its API keys.";
    SERVICE_ACCOUNT_DELETED, ServiceAccountDeleted, about_tenant, "auth.service_account_deleted", "A service account was deleted with its API keys and roles (`before.name`); `auth.user_deleted` follows for the same id.";
    USER_DELETED, UserDeleted, about_tenant, "auth.user_deleted", "A user account was deleted; `before.id` is its id. Modules that keep data about users delete theirs when they receive it.";
    PASSWORD_CHANGED, PasswordChanged, about_tenant, "auth.password_changed", "A user's password was changed; their sessions were ended.";
    SIGNED_IN, SignedIn, about_tenant, "auth.signed_in", "A user signed in; `after.method` says how (`password`, `password_and_mfa`, `passkey`, `email_link`, `oidc`…).";
    SIGN_IN_FAILED, SignInFailed, about_tenant, "auth.sign_in_failed", "A wrong password was given to sign in to an existing account (`after.locked`: this failure locked password sign-in to it for a while; `auth.login_throttled` follows). Never the password, nor the address it came from. Failures for unknown emails are not recorded.";
    LOGIN_THROTTLED, LoginThrottled, about_tenant, "auth.login_throttled", "Password sign-in to an account was locked after too many wrong passwords (`after.scope`: `network` for this email from one network, `account` for this email from every network not used before; `after.retry_after_seconds`). Tell the owner: someone may be guessing their password.";
    NEW_COUNTRY_SIGN_IN, NewCountrySignIn, about_tenant, "auth.new_country_sign_in", "A user signed in from a country (two-letter code from the trusted proxy's header) none of their sessions still on record was opened from, while some were (`after`: session_id, country). Not recorded for a first sign-in, nor when the proxy sends no country.";
    SIGNED_OUT, SignedOut, about_tenant, "auth.signed_out", "A user signed out of one session; `after.session_id` names it when it was ended from the session list.";
    SESSIONS_REVOKED, SessionsRevoked, about_tenant, "auth.sessions_revoked", "Several sessions of a user were ended at once: by the user (`after.kept` is the session they kept) or by an administrator; `after.count` is how many.";
    SESSION_EXPIRED, SessionExpired, about_tenant, "auth.session_expired", "A session reached its absolute lifetime (AUTOXIDE_AUTH_SESSION_MAX_DAYS or the tenant's `auth.session_max_days`) and was ended when it was next used; `after.session_id` names it.";
    REFRESH_TOKEN_REUSED, RefreshTokenReused, about_tenant, "auth.refresh_token_reused", "A used refresh token was sent again; the session (`after.session_id`) was ended in case it was stolen.";
    REVOKED_REFRESH_TOKEN_USED, RevokedRefreshTokenUsed, about_tenant, "auth.revoked_refresh_token_used", "A refresh token of a session that had already been ended (from the session list, by a password change, by an administrator…) and was not yet expired was sent again and refused: it may have been stolen. Not recorded when the session ended because its holder signed out with it. `after.session_id` names the session.";
    ROLE_CREATED, RoleCreated, about_tenant, "auth.role_created", "A role was created.";
    ROLE_UPDATED, RoleUpdated, about_tenant, "auth.role_updated", "A role's name, description or permissions changed.";
    ROLE_DELETED, RoleDeleted, about_tenant, "auth.role_deleted", "A role was deleted.";
    USER_ROLES_CHANGED, UserRolesChanged, about_tenant, "auth.user_roles_changed", "The roles of a user changed.";
    MEMBERSHIPS_CHANGED, MembershipsChanged, about_tenant, "auth.memberships_changed", "The organization units a user works in, or their roles there, changed.";
    API_KEY_CREATED, ApiKeyCreated, about_unit, "auth.api_key_created", "An API key was created.";
    API_KEY_REVOKED, ApiKeyRevoked, about_unit, "auth.api_key_revoked", "An API key was revoked.";
    API_KEY_EXPIRING, ApiKeyExpiring, about_unit, "auth.api_key_expiring", "An API key of a service account stops working soon and nothing has replaced it (`after`: id, owner, name, prefix, expires_at): recorded once per key, 14 days before, or halfway through the life of a key that lives less than 28 days. Tell the people who manage service accounts: create a new key and switch the program to it.";
    OAUTH_GRANTED, OauthGranted, about_tenant, "auth.oauth_granted", "A person approved an MCP / OAuth client to act for them (`after`: grant_id, user_id, client_id, client_name, resource, permissions, days). The client name is what the client called itself.";
    OAUTH_REVOKED, OauthRevoked, about_tenant, "auth.oauth_revoked", "An approval of an MCP / OAuth client was revoked (`after.grant_id`; `after.reason`: `revoked` by a person, `account` when the account was locked or signed out everywhere, `client_revoked`, `code_reused`, `refresh_reused`).";
    OAUTH_REFRESH_TOKEN_REUSED, OauthRefreshTokenReused, about_tenant, "auth.oauth_refresh_token_reused", "A used refresh token of an MCP / OAuth client was sent again, so it may have been stolen, and the person who approved the client is told (`after`: grant_id, client_id, client_host, client_name, already_revoked). When `after.already_revoked` is `false` the approval was revoked now, and `auth.oauth_revoked` with reason `refresh_reused` is recorded in the same transaction; when `true` it had been revoked before (once per approval).";
    GUARDRAIL_SET, GuardrailSet, about_tenant, "auth.guardrail_set", "This tenant set or changed the most permissions a tenant below it can use (`after`: tenant, permissions).";
    GUARDRAIL_REMOVED, GuardrailRemoved, about_tenant, "auth.guardrail_removed", "This tenant removed the guardrail it had set for a tenant below it (`before.tenant_id`).";
    API_KEY_APPROVED, ApiKeyApproved, about_unit, "auth.api_key_approved", "An API key that waited for approval was approved and works from now on (`after`: owner, name, prefix).";
    MFA_ENABLED, MfaEnabled, about_tenant, "auth.mfa_enabled", "A user turned on two-step sign-in.";
    MFA_DISABLED, MfaDisabled, about_tenant, "auth.mfa_disabled", "Two-step sign-in was turned off, by the user or by an administrator, or removed while the account was locked out (`after.locked_out`).";
    MFA_LOCKED, MfaLocked, about_tenant, "auth.mfa_locked", "Codes of a user's two-step sign-in are not checked for a while after too many wrong codes in a row (sign-in, confirmation, turning it off), each time the pause starts or grows; `after.locked_until` says until when. Tell the user: someone may know their password or hold one of their sessions. An administrator can reset two-step sign-in.";
    PASSWORD_RESET_REQUESTED, PasswordResetRequested, about_tenant, "auth.password_reset_requested", "A password-reset mail was sent to a user.";
    EMAIL_VERIFICATION_REQUESTED, EmailVerificationRequested, about_tenant + personal, "auth.email_verification_requested", "A mail to confirm an email address was sent; `after.email` is that address.";
    EMAIL_VERIFIED, EmailVerified, about_tenant + personal, "auth.email_verified", "A user confirmed an email address; when it was a new one, it replaced the old (`before.email`).";
    PHONE_VERIFIED, PhoneVerified, about_tenant + personal hashed verifications::PHONE_VERIFIED_HASHED, "auth.phone_verified", "An account got a verified phone number (`after.phone`, E.164): its owner typed the code sent to it by SMS, or an administrator set it (`after.by_administrator`). `before.phone` is the number it replaced. Modules send SMS to the account at this number.";
    PHONE_REMOVED, PhoneRemoved, about_tenant + personal hashed verifications::PHONE_REMOVED_HASHED, "auth.phone_removed", "The verified phone number of an account was removed (`before.phone`; `after.reason`: `user`, `administrator`, or `locked_out` when the account was locked out). No SMS goes to the account any more.";
    IDENTITY_VERIFIED, IdentityVerified, about_tenant + personal, "auth.identity_verified", "The identity of an account was verified by a method (`after`: method, by_owner, provider, verified_at; `before`: the verification by the same method it replaced). Never who the person is. Ask `AccountVerification::identities` for the current state.";
    IDENTITY_VERIFICATION_REMOVED, IdentityVerificationRemoved, about_tenant + personal, "auth.identity_verification_removed", "An identity verification of an account was removed (`before`, one event per method; `after.reason`: `provider` when the module of the provider removed it, `administrator`, or `locked_out` when the account was locked out). The account may still be verified by another method.";
    PASSKEY_ADDED, PasskeyAdded, about_tenant, "auth.passkey_added", "A user added a passkey; `after.name` is its name.";
    EMAIL_CHANGE_REPORTED, EmailChangeReported, about_tenant + personal, "auth.email_change_reported", "The owner of an account reported an email change they did not make (from the mail sent to the old address): the account was signed out everywhere, its password, passkeys, API keys and two-step sign-in removed, and the old address restored when free (`before.email`, `after.email`).";
    EMAIL_CHANGE_CANCELLED, EmailChangeCancelled, about_tenant + personal, "auth.email_change_cancelled", "A user cancelled a pending email change; the link sent to the new address (`before.email`) stopped working.";
    PASSKEY_REMOVED, PasskeyRemoved, about_tenant, "auth.passkey_removed", "A passkey was removed; `before.name` is its name, `after.by_administrator` is `true` when an administrator (or the server operator) removed it.";
    RECOVERY_CODES_REPLACED, RecoveryCodesReplaced, about_tenant, "auth.recovery_codes_replaced", "A user made new recovery codes.";
    RECOVERY_CODE_USED, RecoveryCodeUsed, about_tenant, "auth.recovery_code_used", "A recovery code was used in place of a two-step sign-in code (signing in or confirming the user); `after.remaining` is how many unused codes are left. Never the code.";
    LOGIN_LINK_USED, LoginLinkUsed, about_tenant, "auth.login_link_used", "A user signed in with a link sent by email (two-step sign-in, when on, still followed).";
    INVITATION_CREATED, InvitationCreated, about_unit + personal hashed accounts::INVITATION_CREATED_HASHED, "auth.invitation_created", "Someone was invited by email to work at a unit with given roles (`after`: email, unit, roles, expiry).";
    INVITATION_ACCEPTED, InvitationAccepted, about_unit, "auth.invitation_accepted", "An invitation was accepted: the person (`after.user_id`, created when new) got its roles at its unit.";
    INVITATION_REVOKED, InvitationRevoked, about_unit + personal hashed accounts::INVITATION_REVOKED_HASHED, "auth.invitation_revoked", "An invitation was revoked; its link stopped working.";
    SUPPORT_ACCESS_GRANTED, SupportAccessGranted, about_tenant, "auth.support_access_granted", "Platform staff were granted time-limited access to this tenant's data (`after`: staff account, role, basis, reason, legal reference, expiry).";
    SUPPORT_ACCESS_STARTED, SupportAccessStarted, about_tenant, "auth.support_access_started", "Platform staff entered this tenant's data for the first time under a support access grant.";
    SUPPORT_ACCESS_REVOKED, SupportAccessRevoked, about_tenant, "auth.support_access_revoked", "A support access grant was revoked (`after.revoked_by_tenant` is `true` when the tenant revoked it).";
    SUPPORT_ACCESS_MODE_CHANGED, SupportAccessModeChanged, about_tenant, "auth.support_access_mode_changed", "The tenant changed how platform staff may enter its data (`before.mode` / `after.mode`: `disabled`, `per_request` or `standing`).";
    SUPPORT_ACCESS_REQUESTED, SupportAccessRequested, about_tenant, "auth.support_access_requested", "Platform staff asked to enter this tenant's data (`after`: request id, staff account and name, role, scope, hours, reason, ticket); it waits in the approval requests.";
    SUPPORT_ACCESS_EXPIRED, SupportAccessExpired, about_tenant, "auth.support_access_expired", "A support access grant to this tenant ran out; the staff lost access at its end.";
    SUPPORT_ACCESS_DISCLOSED, SupportAccessDisclosed, about_tenant, "auth.support_access_disclosed", "Recorded in the platform tenant only: the platform lifted the notice hold on a `legal_request` grant (`after.withhold_notice` is `false`); the tenant it names then receives `auth.support_access_granted`.";
    VIEW_AS_STARTED, ViewAsStarted, about_tenant, "auth.view_as_started", "Someone started viewing the workspace as another user, read-only (`after`: session id, viewer, viewed user and realm, support grant, expiry).";
    VIEW_AS_ENDED, ViewAsEnded, about_tenant, "auth.view_as_ended", "A view-as session ended (`after.ended_by`: `actor`, `target` when the end user withdrew consent, or `revoked`).";
    VIEW_AS_CONSENT_ISSUED, ViewAsConsentIssued, about_tenant, "auth.view_as_consent_issued", "An end user made a code that lets support view their account read-only (`after`: user, expiry); never the code.";
    DELEGATION_GRANTED, DelegationGranted, about_tenant, "auth.delegation_granted", "This tenant let holders of one of its roles work in a child tenant (`after`: child tenant, role, unit, expiry, reason).";
    DELEGATION_REVOKED, DelegationRevoked, about_tenant, "auth.delegation_revoked", "A delegation to a child tenant was revoked; holders of the role lose access at their next request.";
    IDENTITY_LINKED, IdentityLinked, about_tenant, "auth.identity_linked", "A sign-in with an outside provider (Google, Microsoft, GitHub, OpenID Connect) was linked to an account (`after`: provider id and slug, identity id, `reason` `verified_email`, `signup` or `user`).";
    IDENTITY_UNLINKED, IdentityUnlinked, about_tenant, "auth.identity_unlinked", "A sign-in with an outside provider was removed from an account (`before`: provider id, identity id).";
    OIDC_PROVIDER_CREATED, OidcProviderCreated, about_tenant, "auth.oidc_provider_created", "A sign-in provider was added to the tenant (`after`: slug, kind, name, issuer; never the client secret).";
    OIDC_PROVIDER_UPDATED, OidcProviderUpdated, about_tenant, "auth.oidc_provider_updated", "A sign-in provider of the tenant was changed (`before` / `after` without the client secret; `after.secret_changed`; `after.configured_by` when another person answers for `issuer` and `client_id` from now on, `null`: nobody).";
    SCIM_TOKEN_CREATED, ScimTokenCreated, about_tenant, "auth.scim_token_created", "A SCIM token was created for the tenant's identity provider (`after`: id, name, prefix; never the token).";
    SCIM_TOKEN_REVOKED, ScimTokenRevoked, about_tenant, "auth.scim_token_revoked", "A SCIM token was revoked; the identity provider using it is refused from now on.";
    SCIM_TOKEN_EXPIRING, ScimTokenExpiring, about_tenant, "auth.scim_token_expiring", "A SCIM token stops working soon (`after`: id, name, prefix, created_by, expires_at): recorded once per token, as `auth.api_key_expiring`. Tell the people who manage SCIM: without a new token the identity provider can no longer push users and groups.";
    SCIM_GROUP_CREATED, ScimGroupCreated, about_tenant, "auth.scim_group_created", "The identity provider created a SCIM group (`after`: id, name, member ids).";
    SCIM_GROUP_UPDATED, ScimGroupUpdated, about_tenant, "auth.scim_group_updated", "The identity provider renamed a SCIM group or changed its members (`after`: name, `added`, `removed` user ids), or an administrator approved a waiting member (`after`: `member`, `added_by`, `approved`).";
    SCIM_GROUP_DELETED, ScimGroupDeleted, about_tenant, "auth.scim_group_deleted", "The identity provider deleted a SCIM group; its mapping rules went with it.";
    SCIM_GROUP_MAPPED, ScimGroupMapped, about_unit, "auth.scim_group_mapped", "A rule now gives the members of a SCIM group a role at a unit (`after`: rule id, group, unit, role).";
    SCIM_GROUP_UNMAPPED, ScimGroupUnmapped, about_unit, "auth.scim_group_unmapped", "A rule from a SCIM group to a role at a unit was removed (`before`: rule id, group, unit, role).";
    OIDC_PROVIDER_DELETED, OidcProviderDeleted, about_tenant, "auth.oidc_provider_deleted", "A sign-in provider was removed from the tenant, with every account link to it.";
    ROLE_ACTIVATION_RULE_SET, RoleActivationRuleSet, about_tenant, "auth.role_activation_rule_set", "How an eligible role is activated changed (`after`: role, max_minutes, requires_approval; no `after`: the role can no longer be activated).";
    ROLE_ACTIVATION_REQUESTED, RoleActivationRequested, about_tenant, "auth.role_activation_requested", "A user asked to activate an eligible role and waits for approval (`after`: activation, role, unit, minutes, reason, approval).";
    ROLE_ACTIVATED, RoleActivated, about_tenant, "auth.role_activated", "An eligible role of a user took effect until `after.expires_at` (`after`: activation, role, unit, minutes, reason, approved_by).";
    ROLE_ACTIVATION_ENDED, RoleActivationEnded, about_tenant, "auth.role_activation_ended", "An activation of an eligible role ended (`after.status`: `ended` by the user, `expired`, `rejected`, `cancelled`).";
    EMERGENCY_ACCOUNT_SET, EmergencyAccountSet, about_tenant, "auth.emergency_account_set", "An account was marked as an emergency (break-glass) account, or the mark was removed (`after.emergency`).";
    EMERGENCY_SIGN_IN, EmergencySignIn, about_tenant, "auth.emergency_sign_in", "An emergency (break-glass) account signed in: every administrator should be told and check why.";
}

mod access;
mod accounts;
#[cfg(test)]
mod tests;
mod verifications;

pub(crate) use access::*;
pub(crate) use accounts::*;
pub(crate) use verifications::*;

/// Chủ thể (subject) của event về người dùng `id`.
pub(crate) fn user_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("auth.user:{id}"))
}
