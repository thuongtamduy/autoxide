//! Sinh refresh token mới (chuỗi ngẫu nhiên và dòng database của nó) và giá trị `acr` của phiên.

use super::*;

/// Số byte ngẫu nhiên của một refresh token: 256 bit.
const REFRESH_TOKEN_BYTES: usize = 32;

/// Thông tin của một phiên, chép sang mỗi refresh token của nó.
pub(super) struct SessionDetails {
    pub(super) started_at: Timestamp,
    /// Lần xác thực gần nhất (đăng nhập, xác nhận lại).
    pub(super) authenticated_at: Timestamp,
    /// Lần đó có yếu tố thứ hai hay passkey.
    pub(super) multi_factor: bool,
    pub(super) user_agent: Option<String>,
    pub(super) sign_in_method: Option<String>,
    pub(super) country: Option<String>,
}

/// Sinh một refresh token mới và dòng database tương ứng (chưa ghi).
pub(super) fn new_refresh_token(
    tenant: &TenantContext,
    user_id: Uuid,
    family_id: Uuid,
    now: Timestamp,
    expires_at: Timestamp,
    session: SessionDetails,
) -> Result<(String, RefreshTokenRow), Error> {
    let token = token::random_token(REFRESH_TOKEN_BYTES)?;
    let row = RefreshTokenRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        family_id,
        user_id,
        token_hash: token::hash_refresh_token(&token),
        expires_at,
        used_at: None,
        revoked_at: None,
        created_at: now,
        user_agent: session.user_agent,
        session_started_at: Some(session.started_at),
        sign_in_method: session.sign_in_method,
        country: session.country,
        authenticated_at: Some(session.authenticated_at),
        authenticated_acr: Some(acr(session.multi_factor).to_owned()),
        signed_out: false,
    };
    Ok((token, row))
}

// `mfa` chỉ khi lần xác thực có mã TOTP hay passkey của Autoxide; OIDC không kèm mã đó là `pwd` vì không biết nhà
// cung cấp ngoài đã hỏi yếu tố thứ hai chưa.
/// Giá trị cột `authenticated_acr` / claim `acr`.
pub(crate) fn acr(multi_factor: bool) -> &'static str {
    if multi_factor {
        autoxide_kernel::unstable::access::ACR_MULTI_FACTOR
    } else {
        autoxide_kernel::unstable::access::ACR_SINGLE_FACTOR
    }
}
