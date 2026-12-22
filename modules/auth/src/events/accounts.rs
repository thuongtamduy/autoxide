//! Kiểu payload của event về tài khoản: người dùng, phiên, xác thực hai bước, passkey, email, lời mời, đăng nhập
//! bằng nhà cung cấp ngoài, SCIM.

use autoxide_kernel::event::Change;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

// Kiểu payload. `///` dưới đây vào schema hợp đồng nên viết tiếng Anh, cho bên nhận event.
// `#[serde(skip_serializing_if = "Option::is_none")]`: khoá vắng khi không có (như `json!` cũ không đặt khoá đó);
// `Option` không `skip`: khoá luôn có, `null` khi không có giá trị. `Option<Option<T>>` có `skip`: ba trạng thái —
// vắng, `null`, có giá trị — cho trường chỉ một vài chỗ ghi đặt.

// Event không mang dữ liệu: payload `{}` (struct có ngoặc nhọn rỗng; `struct X;` sẽ ra `null`).
macro_rules! empty_payload {
    ($($kind:ident, $doc:literal;)*) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Default, Serialize, Schema)]
            pub(crate) struct $kind {}
        )*
    };
}

empty_payload! {
    PasswordChanged, "Payload of `auth.password_changed`: empty (`{}`); the subject names the user.";
    PasswordResetRequested, "Payload of `auth.password_reset_requested`: empty (`{}`); the subject names the user.";
    RecoveryCodesReplaced, "Payload of `auth.recovery_codes_replaced`: empty (`{}`); never the codes.";
    LoginLinkUsed, "Payload of `auth.login_link_used`: empty (`{}`); the subject names the user.";
}

// --- Người dùng ---

/// A user account, as events tell it (never the password hash).
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct UserSnapshot {
    /// The sign-in email.
    pub email: String,
    /// The display name.
    pub name: String,
    /// When the account was disabled; `null` while it is enabled.
    pub disabled_at: Option<Timestamp>,
    /// The preferred language (`null`: none chosen). Absent when the change came from the identity provider (SCIM).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<Option<String>>,
    /// The preferred time zone (`null`: none chosen). Absent when the change came from the identity provider (SCIM).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<Option<String>>,
}

/// Payload of `auth.user_created`: `after` is the new account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UserCreated {
    /// The new account.
    pub after: CreatedUser,
}

/// A new user account; the shape depends on how it was created.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum CreatedUser {
    /// Created by an administrator, by sign-up, by accepting an invitation or from the command line.
    Account(CreatedAccount),
    /// Provisioned by the organization's identity provider (SCIM).
    Scim(ScimCreatedAccount),
}

/// A user account created by an administrator, by sign-up, by accepting an invitation or from the command line.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CreatedAccount {
    /// The sign-in email.
    pub email: String,
    /// The display name.
    pub name: String,
    /// Whether the account got the built-in `admin` role.
    pub admin: bool,
}

/// A user account provisioned through SCIM.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimCreatedAccount {
    #[serde(flatten)]
    pub user: UserSnapshot,
    /// Always `true`: the identity provider created the account.
    pub scim: bool,
}

/// Payload of `auth.user_updated`: the account before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UserUpdated(pub Change<UserSnapshot>);

/// A service account, as events tell it: it has no email or other personal data.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct ServiceAccountSnapshot {
    /// The display name.
    pub name: String,
    /// When the service account was disabled; `null` while it is enabled.
    pub disabled_at: Option<Timestamp>,
}

/// Payload of `auth.service_account_created`: `after` is the new service account; the subject names it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ServiceAccountCreated {
    /// The new service account.
    pub after: ServiceAccountSnapshot,
}

/// Payload of `auth.service_account_updated`: the service account before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ServiceAccountUpdated(pub Change<ServiceAccountSnapshot>);

/// Payload of `auth.service_account_deleted`: the service account as it was; the subject names it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ServiceAccountDeleted {
    /// The deleted service account.
    pub before: ServiceAccountSnapshot,
}

/// Payload of `auth.user_deleted` (a contract with every module): `before.id` is the deleted account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UserDeleted {
    /// The deleted account.
    pub before: DeletedUser,
}

/// A deleted user account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeletedUser {
    /// The account's id.
    pub id: Uuid,
}

/// Payload of `auth.access_revoked` (a contract with every module).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AccessRevoked {
    /// The account whose ways in were cut.
    pub after: RevokedAccess,
}

/// The account whose ways in were cut, and why.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevokedAccess {
    /// The account's id.
    pub user_id: Uuid,
    /// `locked_out`, `recovered`, `sessions_revoked`, `disabled` or `deleted`.
    pub reason: String,
}

// --- Phiên, đăng nhập ---

/// How a user signed in.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignInMethod {
    /// `password`, `password_and_mfa`, `passkey`, `email_link`, `oidc`…
    pub method: String,
}

/// A failed password sign-in, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignInFailure {
    /// This failure locked password sign-in to the account for a while.
    pub locked: bool,
}

/// Payload of `auth.sign_in_failed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignInFailed {
    pub after: SignInFailure,
}

/// A lock of password sign-in, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LoginLock {
    /// `network`: this email from one network; `account`: this email from every network not used before.
    pub scope: String,
    /// Seconds until a password is checked again.
    pub retry_after_seconds: u64,
}

/// Payload of `auth.login_throttled`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LoginThrottled {
    pub after: LoginLock,
}

/// A sign-in from a new country.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct NewCountry {
    /// The new session.
    pub session_id: uuid::Uuid,
    /// Two-letter ISO 3166-1 code.
    pub country: String,
}

/// Payload of `auth.new_country_sign_in`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct NewCountrySignIn {
    pub after: NewCountry,
}

/// Payload of `auth.signed_in`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SignedIn {
    /// How the user signed in.
    pub after: SignInMethod,
}

/// Payload of `auth.emergency_sign_in`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmergencySignIn {
    /// How the emergency account signed in.
    pub after: SignInMethod,
}

/// Payload of `auth.signed_out`: empty (`{}`) when the user signed out of the current session.
#[derive(Debug, Default, Serialize, Schema)]
pub(crate) struct SignedOut {
    /// The session ended from the session list; absent when the user signed out of the current session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<EndedSession>,
}

/// Payload of `auth.session_expired`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SessionExpired {
    /// The session that reached its lifetime.
    pub after: EndedSession,
}

/// A session ended from the session list, or one that reached its lifetime.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndedSession {
    /// The session's id.
    pub session_id: Uuid,
}

/// Payload of `auth.refresh_token_reused`; the subject names the user.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RefreshTokenReused {
    /// The session that was ended because one of its refresh tokens was sent again.
    pub after: EndedSession,
}

/// Payload of `auth.revoked_refresh_token_used`; the subject names the user.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevokedRefreshTokenUsed {
    /// The ended session whose refresh token was sent again.
    pub after: EndedSession,
}

/// Payload of `auth.recovery_code_used`; the subject names the user.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RecoveryCodeUsed {
    /// What is left after the use.
    pub after: RecoveryCodesLeft,
}

/// Unused recovery codes after one was used.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RecoveryCodesLeft {
    /// How many unused recovery codes the user has left.
    pub remaining: u64,
}

/// Payload of `auth.sessions_revoked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SessionsRevoked {
    /// How many sessions ended and which was kept.
    pub after: EndedSessions,
}

/// Sessions ended at once.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndedSessions {
    /// How many sessions were ended.
    pub count: u64,
    /// The session the user kept; `null` when every session was ended.
    pub kept: Option<Uuid>,
}

// --- Xác thực hai bước, passkey ---

/// A two-step sign-in method.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaMethod {
    /// Always `totp`.
    pub method: String,
}

/// Who turned something off.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ByAdministrator {
    /// `true` when an administrator (or the server operator) did it, `false` when the user did.
    pub by_administrator: bool,
}

/// Payload of `auth.mfa_enabled`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaEnabled {
    /// The method turned on.
    pub after: MfaMethod,
}

/// Payload of `auth.mfa_disabled`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaDisabled {
    /// The method turned off.
    pub before: MfaMethod,
    /// Who turned it off, and why.
    pub after: MfaTurnedOff,
}

/// Who turned two-step sign-in off, and whether it went with locking the account out.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaTurnedOff {
    /// `true` when an administrator (or the server operator) did it, `false` otherwise.
    pub by_administrator: bool,
    /// `true` when it was removed while every way into the account was cut (the mailbox owner claimed an unverified
    /// account, or SCIM took over or re-addressed it); no "two-step sign-in turned off" security mail is sent for it.
    pub locked_out: bool,
}

/// Second-factor checks of an account, paused after too many wrong codes in a row.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaLock {
    /// Wrong codes in a row so far.
    pub failed_attempts: i32,
    /// When codes are checked again; each further wrong code doubles the wait, up to a day.
    pub locked_until: Timestamp,
}

/// Payload of `auth.mfa_locked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MfaLocked {
    /// The pause.
    pub after: MfaLock,
}

/// A passkey, as events tell it (never the credential).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PasskeySnapshot {
    /// The passkey's name.
    pub name: String,
}

/// Payload of `auth.passkey_added`: `after` is the new passkey.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PasskeyAdded(pub Change<PasskeySnapshot>);

/// Payload of `auth.passkey_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PasskeyRemoved {
    /// The removed passkey.
    pub before: PasskeySnapshot,
    /// Present (`by_administrator: true`) only when an administrator or the server operator removed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<ByAdministrator>,
}

// --- Email ---

/// An email address of an account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmailAddress {
    /// The address.
    pub email: String,
}

/// Payload of `auth.email_verification_requested`: `after.email` is the address the mail went to.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmailVerificationRequested(pub Change<EmailAddress>);

/// Payload of `auth.email_verified`: `after.email` is the confirmed address; `before.email` the old one when it
/// changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmailVerified(pub Change<EmailAddress>);

/// Payload of `auth.email_change_cancelled`: `before.email` is the address that was waiting.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmailChangeCancelled(pub Change<EmailAddress>);

/// Payload of `auth.email_change_reported`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmailChangeReported {
    /// The address the account had when the owner reported.
    pub before: EmailAddress,
    /// The address the account has now.
    pub after: ReportedEmail,
}

/// The address of an account after its owner reported an email change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReportedEmail {
    /// The address.
    pub email: String,
    /// Whether the old address was given back (it was still free).
    pub restored: bool,
}

// --- Số điện thoại ---

/// A phone number of an account, E.164 (`+84912345678`).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneSnapshot {
    /// The number.
    pub phone: String,
}

/// A phone number that became the account's verified number.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VerifiedPhone {
    /// The number.
    pub phone: String,
    /// `true`: an administrator set it; `false`: the owner typed the code sent to it.
    pub by_administrator: bool,
}

/// Payload of `auth.phone_verified`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneVerified {
    /// The verified number it replaced; absent when the account had none. The same number as `after.phone` when the
    /// owner verified the number an administrator had set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<PhoneSnapshot>,
    /// The new verified number.
    pub after: VerifiedPhone,
}

/// Why a verified phone number was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedPhone {
    /// `user`, `administrator` or `locked_out`.
    pub reason: String,
}

/// Payload of `auth.phone_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneRemoved {
    /// The number that was removed.
    pub before: PhoneSnapshot,
    /// Why.
    pub after: RemovedPhone,
}

// Số điện thoại chỉ lưu dạng băm ở bản sao bền (audit): `EventInfo::hashed`.
pub(crate) const PHONE_VERIFIED_HASHED: &[&str] = &["before.phone", "after.phone"];
pub(crate) const PHONE_REMOVED_HASHED: &[&str] = &["before.phone"];

// --- Xác thực danh tính ---

/// One identity verification of an account; never who the person is.
#[derive(Debug, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct IdentitySnapshot {
    /// `electronic_id_1`, `electronic_id_2`, `electronic_id`, `id_card_chip`, `digital_signature`, `in_person` or
    /// `other:<name>`; more values may come.
    pub method: String,
    /// `true`: the owner of the account verified themselves; `false`: someone recorded it for them.
    pub by_owner: bool,
    /// Name of the identity provider, as the module that connects it calls it.
    pub provider: String,
    /// When the provider verified it.
    pub verified_at: Timestamp,
    /// Kind of document staff compared with the person (`identity_card`, `passport`, `other`); absent for other methods.
    /// Never its number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

/// Payload of `auth.identity_verified`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerified {
    /// The verification by the same method it replaced; absent when there was none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<IdentitySnapshot>,
    /// The verification now.
    pub after: IdentitySnapshot,
}

/// Why an identity verification was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedIdentity {
    /// `provider`, `administrator` or `locked_out`.
    pub reason: String,
}

/// Payload of `auth.identity_verification_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerificationRemoved {
    /// The verification that was removed.
    pub before: IdentitySnapshot,
    /// Why.
    pub after: RemovedIdentity,
}

// --- Lời mời ---

/// An invitation, as events tell it (never its link).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct InvitationSnapshot {
    /// The invited address.
    pub email: String,
    /// The unit the roles are given at.
    pub org_id: Uuid,
    /// The roles given.
    pub role_ids: Vec<Uuid>,
    /// `pending`, `accepted` or `revoked`.
    pub status: String,
    /// When the invitation lapses.
    pub expires_at: Timestamp,
    /// The caller's own reference; `null` when none was given.
    pub reference: Option<String>,
}

/// Payload of `auth.invitation_created`: `after` is the new invitation.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct InvitationCreated(pub Change<InvitationSnapshot>);

// Email người được mời chỉ lưu dạng băm ở bản sao bền (audit): `EventInfo::hashed`.
pub(crate) const INVITATION_CREATED_HASHED: &[&str] = &["after.email"];
pub(crate) const INVITATION_REVOKED_HASHED: &[&str] = &["before.email", "after.email"];

/// Payload of `auth.invitation_revoked`: the invitation before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct InvitationRevoked(pub Change<InvitationSnapshot>);

/// Payload of `auth.invitation_accepted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct InvitationAccepted {
    /// The accepted invitation.
    pub after: AcceptedInvitation,
}

/// An accepted invitation.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AcceptedInvitation {
    /// The invitation's id.
    pub invitation_id: Uuid,
    /// The person who accepted (created when new).
    pub user_id: Uuid,
    /// The unit the roles were given at.
    pub org_id: Uuid,
    /// The roles given.
    pub role_ids: Vec<Uuid>,
}

// --- Đăng nhập bằng nhà cung cấp ngoài (OIDC) ---

/// Payload of `auth.identity_linked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityLinked {
    /// The new link.
    pub after: LinkedIdentity,
}

/// A sign-in with an outside provider linked to an account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LinkedIdentity {
    /// The link's id.
    pub identity_id: Uuid,
    /// The provider's id.
    pub provider_id: Uuid,
    /// The provider's slug.
    pub provider: String,
    /// `verified_email`, `signup` or `user`.
    pub reason: String,
}

/// Payload of `auth.identity_unlinked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityUnlinked {
    /// The removed link.
    pub before: IdentityLink,
}

/// A link between an account and a sign-in with an outside provider.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityLink {
    /// The link's id.
    pub identity_id: Uuid,
    /// The provider's id.
    pub provider_id: Uuid,
}

/// A sign-in provider of the tenant, as events tell it (never the client secret).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OidcProviderSnapshot {
    /// The provider's short name in sign-in addresses.
    pub slug: String,
    /// `oidc`, `google`, `microsoft` or `github`.
    pub kind: String,
    /// The name shown to people.
    pub name: String,
    /// The OpenID Connect issuer; `null` for built-in kinds.
    pub issuer: Option<String>,
    /// The client id at the provider.
    pub client_id: String,
    /// The scopes asked for, space separated.
    pub scopes: String,
    /// The addresses the provider may send people back to.
    pub redirect_uris: Vec<String>,
    /// Only emails of these domains may sign in; `null`: any domain.
    pub allowed_email_domains: Option<Vec<String>>,
    /// Whether a sign-in may create an account.
    pub allow_signup: bool,
    /// The realm of accounts it signs in.
    pub realm: String,
    /// The unit new accounts join; `null`: none.
    pub default_org_id: Option<Uuid>,
    /// The role new accounts get; `null`: none.
    pub default_role_id: Option<Uuid>,
    /// Whether people can sign in with it.
    pub enabled: bool,
}

/// Payload of `auth.oidc_provider_created`: `after` is the new provider.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OidcProviderCreated(pub Change<OidcProviderSnapshot>);

/// Payload of `auth.oidc_provider_deleted`: `before` is the removed provider.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OidcProviderDeleted(pub Change<OidcProviderSnapshot>);

/// Payload of `auth.oidc_provider_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OidcProviderUpdated {
    /// The provider before.
    pub before: OidcProviderSnapshot,
    /// The provider after.
    pub after: UpdatedOidcProvider,
}

/// A sign-in provider after a change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UpdatedOidcProvider {
    #[serde(flatten)]
    pub provider: OidcProviderSnapshot,
    /// Whether the client secret was replaced (never the secret itself).
    pub secret_changed: bool,
    /// Present (always `null`) only when the person who configured the provider lost that role because their
    /// account was locked or recovered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_by: Option<Option<Uuid>>,
}

// --- SCIM ---

/// A SCIM token, as events tell it (never the token).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimTokenSnapshot {
    /// The token's id.
    pub id: Uuid,
    /// The token's name.
    pub name: String,
    /// The visible start of the token, to recognize it.
    pub prefix: String,
}

/// Payload of `auth.scim_token_created`: `after` is the new token.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimTokenCreated(pub Change<ScimTokenSnapshot>);

/// Payload of `auth.scim_token_revoked`: `before` is the revoked token.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimTokenRevoked(pub Change<ScimTokenSnapshot>);

/// Payload of `auth.scim_group_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupCreated {
    /// The new group.
    pub after: CreatedScimGroup,
}

/// A SCIM group the identity provider created.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CreatedScimGroup {
    /// The group's id.
    pub id: Uuid,
    /// The group's name.
    pub display_name: String,
    /// The member user ids.
    pub members: Vec<Uuid>,
}

/// Payload of `auth.scim_group_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupDeleted {
    /// The deleted group.
    pub before: DeletedScimGroup,
}

/// A SCIM group the identity provider deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeletedScimGroup {
    /// The group's id.
    pub id: Uuid,
    /// The group's name.
    pub display_name: String,
    /// How many members it had.
    pub members: usize,
}

/// Payload of `auth.scim_group_updated`: a sync by the identity provider, or an administrator approving a waiting
/// member.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum ScimGroupUpdated {
    /// The identity provider renamed the group or changed its members.
    Synced(ScimGroupSynced),
    /// An administrator approved a waiting member.
    MemberApproved(ScimMemberApproved),
}

/// The identity provider renamed a SCIM group or changed its members.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupSynced {
    /// The group's name before.
    pub before: ScimGroupName,
    /// The group's name after and the member changes.
    pub after: ScimGroupSync,
}

/// The name of a SCIM group.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupName {
    /// The group's name.
    pub display_name: String,
}

/// A SCIM group after a sync.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupSync {
    /// The group's name.
    pub display_name: String,
    /// The user ids that joined.
    pub added: Vec<Uuid>,
    /// The user ids that left.
    pub removed: Vec<Uuid>,
}

/// An administrator approved a waiting member of a SCIM group.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimMemberApproved {
    /// The member before.
    pub before: WaitingScimMember,
    /// The member after.
    pub after: ApprovedScimMember,
}

/// A SCIM group member waiting for approval.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WaitingScimMember {
    /// The member's user id.
    pub member: Uuid,
    /// Who vouched for the member; `null` when nobody.
    pub added_by: Option<Uuid>,
}

/// An approved SCIM group member.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApprovedScimMember {
    /// The member's user id.
    pub member: Uuid,
    /// The administrator who approved.
    pub added_by: Uuid,
    /// Always `true`.
    pub approved: bool,
    /// Whether the approver took over vouching for the account.
    pub vouched: bool,
}

/// Payload of `auth.scim_group_mapped`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupMapped {
    /// The new rule.
    pub after: ScimMapping,
}

/// A rule giving the members of a SCIM group a role at a unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimMapping {
    /// The rule's id.
    pub id: Uuid,
    /// The group's name.
    pub group: String,
    /// The unit.
    pub org_id: Uuid,
    /// The role.
    pub role_id: Uuid,
}

/// Payload of `auth.scim_group_unmapped`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScimGroupUnmapped {
    /// The removed rule.
    pub before: RemovedScimMapping,
}

/// A removed rule from a SCIM group to a role at a unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedScimMapping {
    /// The rule's id.
    pub id: Uuid,
    /// The group's id.
    pub group_id: Uuid,
    /// The unit.
    pub org_id: Uuid,
    /// The role.
    pub role_id: Uuid,
}
