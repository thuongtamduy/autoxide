//! Access token: cấp token "xem như", kiểm access token và header `Authorization`.

use super::*;

impl SessionService {
    /// Token "xem như", xem [`token::AccessTokens::issue_view_as`].
    pub(crate) async fn issue_view_as(
        &self,
        tenant: autoxide_kernel::tenancy::TenantId,
        target: Uuid,
        actor: Uuid,
        session: Uuid,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<String, Error> {
        self.access_tokens.issue_view_as(tenant, target, actor, session, now, expires_at).await
    }

    /// Kiểm access token `token` (không có chữ `Bearer`): khách ghi trong token, người dùng, phiên,
    /// lần xác thực gần nhất. Chữ ký đã kiểm bằng khoá của đúng khách đó; chưa hỏi database nào.
    pub(crate) async fn verify_access(&self, token: &str) -> Result<token::Verified, Error> {
        self.access_tokens.verify(token, Timestamp::now()).await
    }

    /// Như [`verify_access`](Self::verify_access) với nguyên giá trị header `Authorization` (`Bearer …`).
    pub(crate) async fn verify_bearer(
        &self,
        authorization: Option<&str>,
    ) -> Result<token::Verified, Error> {
        self.verify_access(bearer_token(authorization)?).await
    }

    /// Người dùng `user_id` của một access token đã kiểm, tra ở khách `tenant` của token: không
    /// còn thì token sai; bị khoá thì `auth.user_disabled`. Cho test: request đi qua
    /// `RequestAuthenticator`, đọc người dùng cùng quyền trong một câu.
    #[cfg(test)]
    pub(crate) async fn token_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<User, Error> {
        let user = self.users.get(tenant, user_id).await?.ok_or_else(token::invalid_token)?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        Ok(user)
    }

    /// Người dùng của access token trong header `Authorization` (nguyên giá trị), ở khách
    /// `tenant` đã biết: token của khách khác là token sai. Cho test; request đi qua
    /// `RequestAuthenticator` (khách lấy từ token).
    #[cfg(test)]
    pub(crate) async fn authenticate(
        &self,
        tenant: &TenantContext,
        authorization: Option<&str>,
    ) -> Result<User, Error> {
        let verified = self.verify_access(bearer_token(authorization)?).await?;
        if verified.tenant != tenant.id() {
            return Err(token::invalid_token());
        }
        self.token_user(tenant, verified.user).await
    }
}

/// Lấy token từ giá trị header `Authorization: Bearer <token>` (RFC 6750). Chữ
/// `Bearer` không phân biệt hoa thường.
pub(crate) fn bearer_token(authorization: Option<&str>) -> Result<&str, Error> {
    let missing = || Error::unauthenticated("auth.missing_token", "You need to sign in.");
    let value = authorization.ok_or_else(missing)?.trim();
    let (scheme, token) = value.split_once(' ').ok_or_else(missing)?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(missing());
    }
    Ok(token)
}

/// Thử phá header `Authorization`.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn header_bat_ky_khong_panic(raw in proptest::option::of("\\PC{0,120}")) {
            if let Ok(token) = bearer_token(raw.as_deref()) {
                prop_assert!(!token.is_empty() && token == token.trim());
            }
        }

        #[test]
        fn bearer_khong_phan_biet_hoa_thuong(
            scheme in "[bB][eE][aA][rR][eE][rR]",
            token in "[A-Za-z0-9._~+/=-]{1,80}",
        ) {
            let header = format!("{scheme} {token}");
            prop_assert_eq!(bearer_token(Some(&header)).unwrap(), token.as_str());
        }
    }
}
