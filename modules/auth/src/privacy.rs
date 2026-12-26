//! Phần dữ liệu cá nhân module `auth` giữ về một người dùng, cho bản xuất dữ liệu
//! (`GET /api/v1/auth/me/export`). Không có secret: không mật khẩu, hash, token, secret
//! TOTP, mã đồng ý hay khoá công khai của passkey. Có liên kết đăng nhập ngoài (subject, email).
//!
//! Căn cứ: quyền của chủ thể dữ liệu được biết và nhận bản dữ liệu cá nhân của mình (Luật Bảo vệ dữ liệu cá nhân
//! 91/2025/QH15, hiệu lực 01/01/2026 — xem mục "Dữ liệu cá nhân" của `docs/DECISIONS.md`): mọi bảng của `auth` có
//! dòng gắn với người đó đều có phần ở đây — hồ sơ, role và membership theo nút, phiên (cả quốc gia, cách đăng nhập),
//! API key, passkey, liên kết ngoài, SCIM, MFA, client OAuth đã duyệt, lời mời đã nhận, lần kích hoạt role, mã đồng ý
//! "xem như" (chỉ thời điểm), dấu tài khoản khẩn cấp, số điện thoại. Bảng theo người nhỏ (vài chục dòng): đọc hết, không trang.

use std::future::Future;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{MAX_LIMIT, Order, Page, PageQuery, PageRequest};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api_key::ApiKeyService;
use crate::mfa::MfaService;
use crate::passkey::PasskeyService;
use crate::role::RoleService;
use crate::session::SessionService;
use crate::user::UserService;

pub(crate) struct AuthPersonalData {
    pub users: Arc<UserService>,
    pub roles: Arc<RoleService>,
    pub sessions: Arc<SessionService>,
    pub api_keys: Arc<ApiKeyService>,
    pub passkeys: Arc<PasskeyService>,
    pub mfa: Arc<MfaService>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for AuthPersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        // Người vào khách này bằng tài khoản của khách khác (uỷ quyền, hỗ trợ), hay tài khoản đã xoá: `auth` không giữ gì về họ ở đây, còn
        // các module khác thì có thể — không làm hỏng cả bản xuất.
        let Some(user) = self.users.get(tenant, user_id).await? else {
            return Ok(Value::Null);
        };
        let roles = self.roles.user_roles(tenant, user_id).await?;
        let sessions = all_pages(|page| {
            let (sessions, tenant) = (self.sessions.clone(), tenant.clone());
            async move { sessions.list_sessions(&tenant, user_id, &page).await }
        })
        .await?;
        let api_keys = all_pages(|page| {
            let (api_keys, tenant) = (self.api_keys.clone(), tenant.clone());
            async move { api_keys.list(&tenant, user_id, &page).await }
        })
        .await?;
        let passkeys = all_pages(|page| {
            let (passkeys, tenant) = (self.passkeys.clone(), tenant.clone());
            async move { passkeys.list(&tenant, user_id, &page).await }
        })
        .await?;
        let mfa = self.mfa.status(tenant, user_id).await?;
        let identities = crate::oidc::identity::for_user(tenant, user_id).await?;
        let scim = crate::scim::link_of(tenant, user_id).await?;
        let memberships = all_pages(|page| {
            let (roles, tenant) = (self.roles.clone(), tenant.clone());
            async move { roles.memberships_page(&tenant, user_id, &page).await }
        })
        .await?;
        let others = Others::of(tenant, user_id, &user.email).await?;
        Ok(json!({
            "profile": {
                "id": user.id,
                "email": user.email,
                "name": user.name,
                "email_verified_at": user.email_verified_at,
                "disabled_at": user.disabled_at,
                "locale": user.locale,
                "time_zone": user.time_zone,
                "last_sign_in_at": others.last_sign_in_at,
                "created_at": user.created_at,
                "updated_at": user.updated_at,
            },
            "roles": roles.iter().map(|role| &role.name).collect::<Vec<_>>(),
            // Role theo từng nút tổ chức (kèm điều kiện, role chỉ "đủ điều kiện").
            "memberships": memberships.iter().map(|membership| json!({
                "org_id": membership.org_id,
                "roles": membership.roles.iter().map(|role| json!({"id": role.id, "name": role.name})).collect::<Vec<_>>(),
                "eligible_role_ids": membership.eligible_role_ids,
                "conditions": membership.conditions,
            })).collect::<Vec<_>>(),
            "sessions": sessions.iter().map(|session| json!({
                "id": session.id,
                "user_agent": session.user_agent,
                "sign_in_method": session.sign_in_method,
                "country": session.country,
                "started_at": session.started_at,
                "last_active_at": session.last_active_at,
                "expires_at": session.expires_at,
            })).collect::<Vec<_>>(),
            "api_keys": api_keys.iter().map(|key| json!({
                "id": key.id,
                "name": key.name,
                "prefix": key.prefix,
                "permissions": key.permissions,
                "expires_at": key.expires_at,
                "last_used_at": key.last_used_at,
                "created_at": key.created_at,
            })).collect::<Vec<_>>(),
            "passkeys": passkeys.iter().map(|passkey| json!({
                "id": passkey.id,
                "name": passkey.name,
                "created_at": passkey.created_at,
                "last_used_at": passkey.last_used_at,
            })).collect::<Vec<_>>(),
            // Danh tính ở nhà cung cấp ngoài: subject, email lúc đăng nhập gần nhất.
            "identities": identities.iter().map(|identity| json!({
                "id": identity.id,
                "provider_id": identity.provider_id,
                "subject": identity.subject,
                "email": identity.email,
                "email_verified": identity.email_verified,
                "created_at": identity.created_at,
                "last_login_at": identity.last_login_at,
                "by_owner": identity.by_owner,
            })).collect::<Vec<_>>(),
            // Liên kết với hệ thống danh tính của khách (SCIM); `null`: không có.
            "scim": scim.map(|link| json!({
                "user_name": link.user_name,
                "external_id": link.external_id,
                "given_name": link.given_name,
                "family_name": link.family_name,
                "created_at": link.created_at,
                "updated_at": link.updated_at,
            })),
            "two_step_sign_in": {
                "totp_enabled": mfa.totp_enabled,
                "recovery_codes_remaining": mfa.recovery_codes_remaining,
            },
            // Client OAuth / MCP người này đã duyệt (cả đã thu hồi, hết hạn còn lưu).
            "oauth_grants": others.grants.iter().map(|grant| json!({
                "id": grant.id,
                "client_id": grant.client_id,
                "client_name": grant.client_name,
                "resource": grant.resource,
                "permissions": grant.permissions(),
                "created_at": grant.created_at,
                "expires_at": grant.expires_at,
                "last_used_at": grant.last_used_at,
                "revoked_at": grant.revoked_at,
            })).collect::<Vec<_>>(),
            // Lời mời người này nhận (đã chấp nhận, hay đang chờ ở email của họ).
            "invitations": others.invitations.iter().map(|invitation| json!({
                "id": invitation.id,
                "email": invitation.email,
                "org_id": invitation.org_id,
                "role_ids": invitation.roles(),
                "invited_by": invitation.invited_by,
                "status": invitation.status,
                "expires_at": invitation.expires_at,
                "created_at": invitation.created_at,
            })).collect::<Vec<_>>(),
            "role_activations": others.activations.iter().map(|activation| json!({
                "id": activation.id,
                "role_id": activation.role_id,
                "org_id": activation.org_id,
                "reason": activation.reason,
                "minutes": activation.minutes,
                "status": activation.status,
                "decided_by": activation.decided_by,
                "starts_at": activation.starts_at,
                "expires_at": activation.expires_at,
                "ended_at": activation.ended_at,
                "created_at": activation.created_at,
            })).collect::<Vec<_>>(),
            // Mã cho phép hỗ trợ "xem như" (người dùng cuối): chỉ thời điểm, không bao giờ mã.
            "view_as_consents": others.consents.iter().map(|consent| json!({
                "id": consent.id,
                "created_at": consent.created_at,
                "expires_at": consent.expires_at,
                "used_at": consent.used_at,
            })).collect::<Vec<_>>(),
            // Số điện thoại đã xác minh và số đang chờ mã (không bao giờ mã); `null`: không có.
            "phone": others.phone.as_ref().map(|row| json!({
                "number": row.number,
                "verified_at": row.verified_at,
                "verified_by": row.verified_by,
                "pending_number": row.pending_number,
                "code_expires_at": row.code_expires_at,
                "updated_at": row.updated_at,
            })),
            // Xác thực danh tính, một dòng mỗi phương thức: mọi thứ máy chủ giữ (không có số định danh hay họ tên).
            "identity_verifications": others.identities.iter().map(|row| json!({
                "method": row.method,
                "by_owner": row.by_owner,
                "provider": row.provider,
                "verified_at": row.verified_at,
                "document": row.document,
                // Không nêu nhân viên nào: đó là dữ liệu của họ (như `GET /me/identity-verification`).
                "recorded_by_staff": row.document.is_some(),
                "provider_reference_hash_kept": row.reference_hash.is_some(),
            })).collect::<Vec<_>>(),
            // Dấu tài khoản khẩn cấp (break-glass); `null`: không phải.
            "emergency_account": others.emergency.as_ref().map(|row| json!({
                "marked_at": row.created_at,
                "marked_by": row.created_by,
            })),
        }))
    }
}

/// Các bảng nhỏ theo người, đọc thẳng (module sở hữu chúng).
struct Others {
    last_sign_in_at: Option<autoxide_kernel::time::Timestamp>,
    grants: Vec<crate::oauth::entity::GrantRow>,
    invitations: Vec<crate::invitation::InvitationRow>,
    activations: Vec<crate::role::activation::ActivationRow>,
    consents: Vec<crate::view_as::ViewAsConsentRow>,
    emergency: Option<crate::role::emergency::EmergencyRow>,
    phone: Option<crate::phone::PhoneRow>,
    identities: Vec<crate::identity_verification::IdentityVerificationRow>,
}

impl Others {
    async fn of(tenant: &TenantContext, user_id: Uuid, email: &str) -> Result<Self, Error> {
        use crate::invitation::InvitationRow;
        use crate::oauth::entity::GrantRow;
        use crate::role::activation::ActivationRow;
        use crate::role::emergency::EmergencyRow;
        use crate::user::entity::UserRow;
        use crate::view_as::ViewAsConsentRow;
        use autoxide_kernel::db::{Cond, Queries as _};
        let read = tenant.db().read();
        let grants = read.find::<GrantRow>().filter(GrantRow::USER_ID.eq(user_id)).all().await?;
        let mut received = Cond::any().with(InvitationRow::ACCEPTED_USER_ID.eq(Some(user_id)));
        // Tài khoản dịch vụ có email rỗng: không khớp lời mời nào theo email.
        if !email.is_empty() {
            received = received.with(InvitationRow::EMAIL.eq(email.to_owned()));
        }
        let invitations = read.find::<InvitationRow>().filter(received).all().await?;
        let activations =
            read.find::<ActivationRow>().filter(ActivationRow::USER_ID.eq(user_id)).all().await?;
        let consents = read
            .find::<ViewAsConsentRow>()
            .filter(ViewAsConsentRow::USER_ID.eq(user_id))
            .all()
            .await?;
        let emergency =
            read.find::<EmergencyRow>().filter(EmergencyRow::USER_ID.eq(user_id)).one().await?;
        let phone = read
            .find::<crate::phone::PhoneRow>()
            .filter(crate::phone::PhoneRow::USER_ID.eq(user_id))
            .one()
            .await?;
        let identities = read
            .find::<crate::identity_verification::IdentityVerificationRow>()
            .filter(crate::identity_verification::IdentityVerificationRow::USER_ID.eq(user_id))
            .all()
            .await?;
        let last_sign_in_at = read
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .one()
            .await?
            .and_then(|row| row.last_sign_in_at);
        Ok(Others {
            last_sign_in_at,
            grants,
            invitations,
            activations,
            consents,
            emergency,
            phone,
            identities,
        })
    }
}

/// Mọi phần tử của một danh sách có pagination, lấy lần lượt từng trang lớn nhất.
async fn all_pages<T, F, Next>(mut fetch: F) -> Result<Vec<T>, Error>
where
    F: FnMut(PageRequest) -> Next,
    Next: Future<Output = Result<Page<T>, Error>>,
{
    let mut request = PageRequest::first(MAX_LIMIT, Order::Asc);
    let mut items = Vec::new();
    loop {
        let page = fetch(request).await?;
        items.extend(page.data);
        match page.pagination.next_cursor {
            Some(cursor) => {
                let query = PageQuery::new(
                    Some(MAX_LIMIT.to_string()),
                    Some(cursor),
                    Some("asc".to_owned()),
                );
                request = PageRequest::try_from(query)?;
            }
            None => return Ok(items),
        }
    }
}
