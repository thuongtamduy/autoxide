//! Kiểu payload của event về quyền: role, membership, kích hoạt role, API key, OAuth, rào khách, hỗ trợ của nền
//! tảng, uỷ quyền cho khách con.

use std::collections::BTreeMap;

use autoxide_kernel::event::Change;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// --- Role, membership ---

/// A role, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleSnapshot {
    /// The role's name.
    pub name: String,
    /// The role's description.
    pub description: String,
    /// The permissions the role grants.
    pub permissions: Vec<String>,
    /// How far each granted permission reaches (permission name → scope).
    pub scopes: BTreeMap<String, String>,
    /// Permissions the role bans; absent when it bans none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub denies: Vec<String>,
    /// Whether holders must use two-step sign-in.
    pub requires_mfa: bool,
}

/// Payload of `auth.role_created`: `after` is the new role.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleCreated(pub Change<RoleSnapshot>);

/// Payload of `auth.role_updated`: the role before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleUpdated(pub Change<RoleSnapshot>);

/// Payload of `auth.role_deleted`: `before` is the deleted role.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleDeleted(pub Change<RoleSnapshot>);

/// The names of a user's roles.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct RoleNames(pub Vec<String>);

/// Payload of `auth.user_roles_changed`: the user's role names before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UserRolesChanged(pub Change<RoleNames>);

/// The organization units a user works in: unit id → the roles there.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct Memberships(pub BTreeMap<String, UnitRoles>);

/// The roles of a user at one unit.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum UnitRoles {
    /// The role names, when the roles take effect without conditions.
    Plain(RoleNames),
    /// The role names and when they take effect.
    Conditional(ConditionalRoles),
}

/// Roles that take effect only under conditions.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct ConditionalRoles {
    /// The role names.
    pub roles: RoleNames,
    /// When the roles take effect.
    pub conditions: crate::role::conditions::Conditions,
}

/// Payload of `auth.memberships_changed`: the user's memberships before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MembershipsChanged(pub Change<Memberships>);

/// How an eligible role is activated.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ActivationRuleSnapshot {
    /// The role's id.
    pub role_id: Uuid,
    /// The role's name.
    pub role: String,
    /// The longest an activation may last, in minutes.
    pub max_minutes: i32,
    /// Whether an activation waits for approval.
    pub requires_approval: bool,
}

/// Payload of `auth.role_activation_rule_set`: the rule before and after; no `after` when the role can no longer be
/// activated.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleActivationRuleSet(pub Change<ActivationRuleSnapshot>);

/// An activation of an eligible role.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ActivationSnapshot {
    /// The activation's id.
    pub activation_id: Uuid,
    /// The user the role is activated for.
    pub user_id: Uuid,
    /// The role's id.
    pub role_id: Uuid,
    /// The role's name; empty when the event does not repeat it.
    pub role: String,
    /// The unit the role is held at.
    pub org_id: Uuid,
    /// How long the activation lasts, in minutes.
    pub minutes: i32,
    /// Why the user asked, or `approver_out_of_scope` when an approver outside its scope decided.
    pub reason: String,
    /// `pending`, `active`, `rejected`, `ended`, `expired` or `cancelled`.
    pub status: String,
    /// The approval request; `null` when none was needed.
    pub approval_id: Option<Uuid>,
    /// When the role took effect; `null` before.
    pub starts_at: Option<Timestamp>,
    /// When the role stops taking effect; `null` before it took effect.
    pub expires_at: Option<Timestamp>,
    /// Who decided the approval (`null`: nobody recorded); present only when an approval was decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<Option<Uuid>>,
}

/// Payload of `auth.role_activation_requested`: `after` is the activation waiting for approval.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleActivationRequested(pub Change<ActivationSnapshot>);

/// Payload of `auth.role_activated`: `after` is the activation that took effect.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleActivated(pub Change<ActivationSnapshot>);

/// Payload of `auth.role_activation_ended`: `after` is the activation that ended.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RoleActivationEnded(pub Change<ActivationSnapshot>);

/// Whether an account is an emergency (break-glass) account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmergencyMark {
    /// `true`: an emergency account.
    pub emergency: bool,
}

/// Payload of `auth.emergency_account_set`: the mark before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EmergencyAccountSet(pub Change<EmergencyMark>);

// --- API key ---

/// An API key, as events tell it (never the key itself or its hash).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeySnapshot {
    /// The key's owner.
    pub user_id: Uuid,
    /// The organization unit the key works at.
    pub org_id: Option<Uuid>,
    /// The key's name.
    pub name: String,
    /// The visible start of the key, to recognize it.
    pub prefix: String,
}

/// Payload of `auth.api_key_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeyCreated {
    /// The new key.
    pub after: IssuedApiKey,
}

/// A new API key with its settings.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IssuedApiKey {
    #[serde(flatten)]
    pub key: ApiKeySnapshot,
    /// The permissions the key carries.
    pub permissions: Vec<String>,
    /// When the key stops working.
    pub expires_at: Timestamp,
    /// The IP addresses or ranges the key works from (comma separated); `null`: any address.
    pub allowed_ips: Option<String>,
    /// What acts with the key (`agent`, `service`…).
    pub kind: String,
    /// The key this one replaces; `null` when it replaces none.
    pub rotated_from: Option<Uuid>,
    /// `active`, or `pending` while it waits for approval.
    pub status: String,
    /// The records the key is limited to; empty when it is not limited to records.
    pub records: Vec<ApiKeyRecord>,
}

/// A record an API key is limited to.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeyRecord {
    /// The kind of record.
    pub kind: String,
    /// The record's id.
    pub id: Uuid,
    /// The relation the key has to the record.
    pub relation: String,
}

/// Payload of `auth.api_key_approved`: `after` is the approved key.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeyApproved(pub Change<ApiKeySnapshot>);

/// Payload of `auth.api_key_revoked`: `before` is the revoked key.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeyRevoked(pub Change<ApiKeySnapshot>);

/// Payload of `auth.api_key_expiring`: `after` is the key that is about to stop working.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ApiKeyExpiring {
    pub after: ExpiringApiKey,
}

/// A key of a service account that stops working soon.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExpiringApiKey {
    /// The key's id.
    pub id: Uuid,
    #[serde(flatten)]
    pub key: ApiKeySnapshot,
    /// When the key stops working.
    pub expires_at: Timestamp,
}

// --- OAuth / MCP ---

/// Payload of `auth.oauth_granted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OauthGranted {
    /// The approval.
    pub after: OauthGrant,
}

/// A person's approval of an MCP / OAuth client.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OauthGrant {
    /// The approval's id.
    pub grant_id: Uuid,
    /// The person who approved.
    pub user_id: Uuid,
    /// The client's id.
    pub client_id: String,
    /// What the client called itself.
    pub client_name: String,
    /// The resource the client may reach.
    pub resource: String,
    /// The permissions the client may use.
    pub permissions: Vec<String>,
    /// How many days the approval lasts.
    pub days: i64,
}

/// Payload of `auth.oauth_revoked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OauthRevoked {
    /// The revoked approval and why.
    pub after: RevokedOauthGrant,
}

/// A revoked approval of an MCP / OAuth client.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevokedOauthGrant {
    /// The approval's id.
    pub grant_id: Uuid,
    /// `revoked`, `account`, `client_revoked`, `code_reused` or `refresh_reused`.
    pub reason: String,
}

/// Payload of `auth.oauth_refresh_token_reused`; the subject names the person who approved the client.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OauthRefreshTokenReused {
    /// The approval one of whose used refresh tokens was sent again.
    pub after: ReusedOauthGrant,
}

/// An approval of an MCP / OAuth client whose used refresh token was sent again. Never the token.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReusedOauthGrant {
    /// The approval's id.
    pub grant_id: Uuid,
    /// The client: for a metadata-document client, the URL of the document.
    pub client_id: String,
    /// Host of `client_id`.
    pub client_host: String,
    /// Name the client gave itself when approved (unverified).
    pub client_name: String,
    /// `true`: the approval had already been revoked (by the person, an administrator, a sign-out everywhere…) and a
    /// refresh token it had already used was sent afterwards; nothing was revoked now. `false`: the approval was revoked
    /// now, because of this reuse.
    pub already_revoked: bool,
}

// --- Rào khách ---

/// Payload of `auth.guardrail_set`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GuardrailSet {
    /// The guardrail.
    pub after: Guardrail,
}

/// The most permissions a tenant below may use.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Guardrail {
    /// The tenant below.
    pub tenant_id: Uuid,
    /// The permissions it may use at most.
    pub max_permissions: Vec<String>,
}

/// Payload of `auth.guardrail_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GuardrailRemoved {
    /// The tenant whose guardrail was removed.
    pub before: GuardrailTenant,
}

/// The tenant a guardrail was set for.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct GuardrailTenant {
    /// The tenant below.
    pub tenant_id: Uuid,
}

// --- Hỗ trợ của nền tảng, xem như ---

/// A support access grant, as events tell it.
// `Deserialize`: bộ chuyển (`support::relay`) đọc lại payload ở outbox khách nền tảng để ghi sang khách đích.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct SupportGrantSnapshot {
    /// The tenant the staff may enter.
    pub tenant_id: Uuid,
    /// The staff account.
    pub staff_user_id: Uuid,
    /// The platform role the staff act with.
    pub role_id: Uuid,
    /// `support` or `legal_request`.
    pub basis: String,
    /// Why access was granted.
    pub reason: String,
    /// The legal document asking for access; `null` when none.
    pub legal_reference: Option<String>,
    /// When access starts.
    pub starts_at: Timestamp,
    /// When access ends.
    pub expires_at: Timestamp,
    /// When the grant was revoked; `null` while it stands.
    pub revoked_at: Option<Timestamp>,
    /// Whether the tenant revoked it.
    pub revoked_by_tenant: bool,
    /// `read` or `write`.
    pub scope: String,
    /// The approved request that led to the grant; `null` when granted directly.
    pub request_id: Option<Uuid>,
    /// Whether the grant is kept from the tenant (`legal_request` only); the tenant receives events about the grant
    /// only while this is `false`.
    // Cố ý KHÔNG `#[serde(default)]`: mặc định `false` thì `support::relay` chuyển cả lần cấp `legal_request` đang giữ
    // kín sang khách. Event ghi trước khi có trường này làm relay báo lỗi (đã được code cũ chép sang khách, không mất gì).
    pub withhold_notice: bool,
}

/// Payload of `auth.support_access_granted`: `after` is the grant.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessGranted(pub Change<SupportGrantSnapshot>);

/// Payload of `auth.support_access_started`: `after` is the grant used.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessStarted(pub Change<SupportGrantSnapshot>);

/// Payload of `auth.support_access_revoked`: the grant before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessRevoked(pub Change<SupportGrantSnapshot>);

/// Payload of `auth.support_access_expired`: `after` is the grant that ran out.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessExpired(pub Change<SupportGrantSnapshot>);

/// Payload of `auth.support_access_disclosed`: the grant before and after the notice hold was lifted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessDisclosed(pub Change<SupportGrantSnapshot>);

/// How platform staff may enter a tenant's data.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportPolicySnapshot {
    /// `disabled`, `per_request` or `standing`.
    pub mode: String,
}

/// Payload of `auth.support_access_mode_changed`: the mode before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessModeChanged(pub Change<SupportPolicySnapshot>);

/// Payload of `auth.support_access_requested`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportAccessRequested {
    /// The request.
    pub after: SupportRequestSnapshot,
}

/// A request of platform staff to enter a tenant's data.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupportRequestSnapshot {
    /// The request's id.
    pub request_id: Uuid,
    /// The staff account.
    pub staff_user_id: Uuid,
    /// The staff member's name.
    pub staff_name: String,
    /// The platform role the staff would act with.
    pub role_id: Uuid,
    /// `read` or `write`.
    pub scope: String,
    /// How many hours the access would last.
    pub hours: i32,
    /// Why the staff ask.
    pub reason: String,
    /// The support ticket; `null` when none.
    pub ticket_reference: Option<String>,
    /// When the request lapses if nobody decides.
    pub expires_at: Timestamp,
}

/// Payload of `auth.view_as_started`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ViewAsStarted {
    /// The view-as session.
    pub after: ViewAsSession,
}

/// A read-only view-as session.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ViewAsSession {
    /// The session's id.
    pub session_id: Uuid,
    /// The person viewing.
    pub actor_id: Uuid,
    /// The user viewed.
    pub target_id: Uuid,
    /// The realm of the user viewed.
    pub target_realm: String,
    /// The support access grant used; `null` when none.
    pub support_grant_id: Option<Uuid>,
    /// When the session ends.
    pub expires_at: Timestamp,
}

/// Payload of `auth.view_as_ended`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ViewAsEnded {
    /// The ended session.
    pub after: EndedViewAs,
}

/// An ended view-as session.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EndedViewAs {
    /// The session's id.
    pub session_id: Uuid,
    /// `actor`, `target` when the end user withdrew consent, or `revoked` (e.g. one of the two accounts was deleted).
    pub ended_by: String,
}

/// Payload of `auth.view_as_consent_issued` (never the code).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ViewAsConsentIssued {
    /// The consent.
    pub after: ViewAsConsent,
}

/// An end user's consent to be viewed by support.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ViewAsConsent {
    /// The end user.
    pub user_id: Uuid,
    /// When the code stops working.
    pub expires_at: Timestamp,
}

// --- Uỷ quyền cho khách con ---

/// A delegation to a child tenant.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DelegationSnapshot {
    /// The child tenant.
    pub child_tenant_id: Uuid,
    /// The role of this tenant whose holders may work in the child tenant.
    pub role_id: Uuid,
    /// The unit of the child tenant the access is given at.
    pub org_id: Uuid,
    /// When the delegation ends; `null`: no end.
    pub expires_at: Option<Timestamp>,
    /// When it was revoked; `null` while it stands.
    pub revoked_at: Option<Timestamp>,
    /// Why it was granted.
    pub reason: String,
}

/// Payload of `auth.delegation_granted`: `after` is the delegation.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DelegationGranted(pub Change<DelegationSnapshot>);

/// Payload of `auth.delegation_revoked`: the delegation before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DelegationRevoked(pub Change<DelegationSnapshot>);
