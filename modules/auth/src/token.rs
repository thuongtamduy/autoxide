//! Access token: JWT (RFC 7519) ký bằng HMAC-SHA256 (`HS256`).
//!
//! Token mang ID người dùng (`sub`), khách của người dùng (`tid`), phiên (`sid`), thời điểm
//! cấp (`iat`) và hết hạn (`exp`), bên cấp (`iss`). Thiếu `tid` hay `sid` (token "xem như" thì `vas` +
//! `act`, không `sid`) là token hỏng. Máy chủ kiểm chữ ký bằng khoá bí mật, không cần
//! hỏi database — nên token phải sống ngắn: nó không thu hồi được trước khi hết hạn.
//!
//! **Khoá ký:** `AUTOXIDE_AUTH_TOKEN_SECRET` nếu đặt; không thì `SecretKey::derive("auth.access_token")` của
//! kernel — cùng khoá trên mọi máy chủ dùng chung khoá gốc, không đổi khi khởi động lại.
//!
//! **Khoá ký theo khách:** mọi khách, kể cả khách mặc định, ký bằng khoá dẫn xuất
//! `HMAC-SHA256(khoá ký, "auth.access_token\0tenant\0<id>")` (khoá ký không bao giờ ký trực tiếp),
//! cùng cách nhãn với `SecretKey::derive_for` của kernel. Đổi `tid` của token sang khách khác mà giữ chữ ký thì chữ ký không khớp
//! khoá của khách kia: token bị từ chối.
//!
//! Tự viết thay vì dùng thư viện `jsonwebtoken`: ta chỉ cần đúng một thuật toán,
//! còn thư viện kéo theo RSA và đường cong elliptic có lỗ hổng chưa vá.
//! Phần dễ sai nhất của JWT — chấp nhận thuật toán do token tự khai (`alg: none`,
//! đổi sang thuật toán khác) — không thể xảy ra ở đây: chỉ `HS256` được nhận.
//!
//! Ngoài ra file này sinh và băm refresh token (chuỗi ngẫu nhiên, không phải JWT).

use autoxide_kernel::time::Timestamp;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
// Một cách làm cho cả chương trình: token ngẫu nhiên và băm SHA-256 của kernel.
pub(crate) use autoxide_kernel::secret::{random_token, sha256};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;
use uuid::Uuid;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::TenantDirectory;

/// Giá trị `iss` của mọi token Autoxide cấp.
const ISSUER: &str = "autoxide";

/// Mục đích của khoá ký access token, trong nhãn dẫn xuất khoá của khách (xem đầu file).
const PURPOSE: &str = "auth.access_token";

/// Phần header của mọi token, đã mã hoá sẵn: `{"alg":"HS256","typ":"JWT"}`.
const HEADER: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    iss: String,
    sub: Uuid,
    /// Khách của người dùng; bắt buộc (`Option` chỉ để báo `invalid_token` thay vì lỗi đọc JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tid: Option<Uuid>,
    iat: i64,
    exp: i64,
    /// Lần đăng nhập hay xác nhận lại gần nhất của phiên (giây Unix, như `auth_time` của OpenID
    /// Connect): việc nhạy cảm đòi nó còn mới. Token cũ không có.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth_time: Option<i64>,
    /// Phiên (họ refresh token) cấp token này: `POST /me/reauth` làm mới đúng phiên đó.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sid: Option<Uuid>,
    /// Mức của lần xác thực đó (`mfa`: có yếu tố thứ hai hay passkey; `pwd`), như `acr` của OpenID Connect
    /// và RFC 9470. Token cũ không có: đọc là `pwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acr: Option<String>,
    /// Token "xem như": người thật đang xem (`act` của RFC 8693); `sub` là người bị xem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    act: Option<ActClaim>,
    /// Token "xem như": phiên trong `auth_view_as_sessions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vas: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct ActClaim {
    sub: Uuid,
}

/// Phiên "xem như" mà token mang.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewAsClaim {
    pub session: Uuid,
    pub actor: Uuid,
}

/// Nội dung đã kiểm của một access token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Verified {
    pub tenant: TenantId,
    pub user: Uuid,
    /// Phiên cấp token; luôn có với access token thường, `None` chỉ với token "xem như".
    pub session: Option<Uuid>,
    /// Lần xác thực gần nhất của phiên; `None` với token cũ.
    pub authenticated_at: Option<Timestamp>,
    /// Lần đó có yếu tố thứ hai hay passkey (`acr` = `mfa`).
    pub multi_factor: bool,
    /// Token "xem như"; `None`: access token thường.
    pub view_as: Option<ViewAsClaim>,
}

#[derive(Debug, Deserialize)]
struct Header {
    alg: String,
}

/// Bộ cấp và kiểm access token.
#[derive(Clone)]
pub(crate) struct AccessTokens {
    /// Khoá cấu hình (`AUTOXIDE_AUTH_TOKEN_SECRET` + `…_PREVIOUS`); `None` thì dẫn từ khoá gốc `secrets`.
    fixed: Option<Keys>,
    secrets: Option<autoxide_kernel::secret::SecretKey>,
    // `OnceCell` của tokio: lần dùng đầu dẫn khoá (có thể đọc khoá gốc trong database), các lần sau dùng lại —
    // đường nóng (kiểm token mỗi request) không thêm truy vấn.
    keys: Arc<OnceCell<Keys>>,
    ttl: Duration,
}

/// Khoá ký hiện tại và các khoá cũ chỉ để KIỂM token ký trước khi đổi khoá.
#[derive(Clone)]
struct Keys {
    key: Vec<u8>,
    previous: Vec<Vec<u8>>,
}

/// Mục đích của khoá ký khi dẫn từ khoá gốc của kernel (`SecretKey::derive`).
const DERIVED_PURPOSE: &str = "auth.access_token";

// Tự viết `Debug` để khoá không bao giờ lọt vào log.
impl std::fmt::Debug for AccessTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokens").field("ttl", &self.ttl).finish_non_exhaustive()
    }
}

impl AccessTokens {
    /// Ký bằng khoá cấu hình `key`.
    pub(crate) fn new(key: Vec<u8>, ttl: Duration) -> Self {
        AccessTokens {
            fixed: Some(Keys { key, previous: Vec::new() }),
            secrets: None,
            keys: Arc::new(OnceCell::new()),
            ttl,
        }
    }

    /// Ký bằng khoá dẫn từ khoá gốc của chương trình (`AUTOXIDE_SECRET_KEY`, hay khoá kernel giữ trong database):
    /// mọi máy chủ dùng chung database / `AUTOXIDE_SECRET_KEY` có cùng khoá, khởi động lại không đổi khoá. Đổi
    /// khoá gốc (cũ vào `AUTOXIDE_SECRET_KEY_PREVIOUS`) thì token ký bằng khoá cũ vẫn được nhận.
    pub(crate) fn derived(secrets: autoxide_kernel::secret::SecretKey, ttl: Duration) -> Self {
        AccessTokens { fixed: None, secrets: Some(secrets), keys: Arc::new(OnceCell::new()), ttl }
    }

    /// Nhận thêm token ký bằng các khoá cũ `previous` trong lúc đổi khoá: token mới vẫn
    /// ký bằng khoá hiện tại, nên đổi khoá không đăng xuất ai. Định dạng token không đổi (không
    /// thêm `kid`): token đang nằm ở client vẫn đọc được. Chỉ cho khoá cấu hình.
    pub(crate) fn with_previous(mut self, previous: Vec<Vec<u8>>) -> Self {
        if let Some(fixed) = &mut self.fixed {
            fixed.previous = previous;
        }
        self
    }

    async fn keys(&self) -> Result<&Keys, Error> {
        self.keys
            .get_or_try_init(|| async {
                if let Some(fixed) = &self.fixed {
                    return Ok(fixed.clone());
                }
                let secrets = self
                    .secrets
                    .as_ref()
                    .ok_or_else(|| Error::internal("access tokens: no signing key"))?;
                let mut keys = secrets.verification_keys(DERIVED_PURPOSE).await?.into_iter();
                let key = keys
                    .next()
                    .ok_or_else(|| Error::internal("access tokens: no signing key"))?
                    .to_vec();
                Ok(Keys { key, previous: keys.map(|key| key.to_vec()).collect() })
            })
            .await
    }

    /// Thời gian sống của một token.
    pub(crate) fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Cấp token cho người dùng `user` của khách `tenant`, tính từ `now`, thuộc phiên `session`
    /// (kèm lần xác thực gần nhất và mức của nó).
    pub(crate) async fn issue(
        &self,
        tenant: TenantId,
        user: Uuid,
        now: Timestamp,
        session: crate::session::Stamp,
    ) -> Result<String, Error> {
        let iat = now.as_unix_seconds();
        let ttl = i64::try_from(self.ttl.as_secs()).map_err(Error::internal)?;
        let claims = Claims {
            iss: ISSUER.to_owned(),
            sub: user,
            tid: Some(tenant.as_uuid()),
            iat,
            // Không sống quá phiên: phiên sắp chạm hạn tuyệt đối thì access token cuối cũng hết cùng lúc.
            exp: (iat + ttl).min(session.ends_at.as_unix_seconds()),
            auth_time: Some(session.authenticated_at.as_unix_seconds()),
            sid: Some(session.id),
            acr: Some(crate::session::acr(session.multi_factor).to_owned()),
            act: None,
            vas: None,
        };
        self.sign(tenant, &claims).await
    }

    /// Token "xem như": `sub` = người bị xem `target`, `act.sub` = người xem `actor`, `vas` = phiên
    /// `session`, hết hạn lúc `expires_at` (không refresh token, không gia hạn).
    pub(crate) async fn issue_view_as(
        &self,
        tenant: TenantId,
        target: Uuid,
        actor: Uuid,
        session: Uuid,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<String, Error> {
        let claims = Claims {
            iss: ISSUER.to_owned(),
            sub: target,
            tid: Some(tenant.as_uuid()),
            iat: now.as_unix_seconds(),
            exp: expires_at.as_unix_seconds(),
            auth_time: None,
            sid: None,
            acr: None,
            act: Some(ActClaim { sub: actor }),
            vas: Some(session),
        };
        self.sign(tenant, &claims).await
    }

    async fn sign(&self, tenant: TenantId, claims: &Claims) -> Result<String, Error> {
        let key = &self.keys().await?.key;
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(Error::internal)?);
        let signing_input = format!("{HEADER}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(
            signer(key, tenant, claims.vas.is_some(), &signing_input)?.finalize().into_bytes(),
        );
        Ok(format!("{signing_input}.{signature}"))
    }

    /// Kiểm `token` tại thời điểm `now`; hợp lệ thì trả (khách, ID người dùng). Khách đọc từ
    /// claim `tid` TRƯỚC khi kiểm chữ ký — để chọn khoá — rồi chữ ký phải khớp khoá của đúng khách
    /// đó: `tid` giả không qua được.
    pub(crate) async fn verify(&self, token: &str, now: Timestamp) -> Result<Verified, Error> {
        // Đúng ba phần `header.payload.signature`; chữ ký phủ `header.payload`.
        let (signing_input, signature) = token.rsplit_once('.').ok_or_else(invalid_token)?;
        let (header, payload) = signing_input.split_once('.').ok_or_else(invalid_token)?;
        if payload.contains('.') {
            return Err(invalid_token());
        }
        // Kiểm header TRƯỚC: chỉ nhận đúng HS256, không tin thuật toán token tự khai.
        let header: Header = decode_json(header)?;
        if header.alg != "HS256" {
            return Err(invalid_token());
        }
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| invalid_token())?;
        // Nội dung chưa được tin: chỉ đọc `tid` để chọn khoá kiểm chữ ký.
        let claims: Claims = decode_json(payload)?;
        // Mọi token đang cấp đều mang `tid`; thiếu là token hỏng (phiên bản 0.x không giữ đường token cũ).
        let tenant = claims.tid.map(TenantId::from_uuid).ok_or_else(invalid_token)?;
        // `verify_slice` so sánh trong thời gian không đổi: không lộ dần chữ ký đúng
        // qua thời gian trả lời. Thử khoá hiện tại rồi từng khoá cũ (đang đổi khoá).
        let keys = self.keys().await?;
        let mut valid = false;
        for key in std::iter::once(&keys.key).chain(&keys.previous) {
            if signer(key, tenant, claims.vas.is_some(), signing_input)?
                .verify_slice(&signature)
                .is_ok()
            {
                valid = true;
                break;
            }
        }
        if !valid {
            return Err(invalid_token());
        }

        if claims.iss != ISSUER {
            return Err(invalid_token());
        }
        if claims.exp <= now.as_unix_seconds() {
            return Err(Error::unauthenticated(
                "auth.token_expired",
                "Your session has expired. Sign in again.",
            ));
        }
        Ok(Verified {
            tenant,
            user: claims.sub,
            session: claims.sid,
            authenticated_at: claims.auth_time.and_then(Timestamp::from_unix_seconds),
            multi_factor: claims.acr.as_deref()
                == Some(autoxide_kernel::unstable::access::ACR_MULTI_FACTOR),
            // Chỉ nhận khi có đủ cả hai: thiếu một trong hai là token hỏng, không phải token thường.
            view_as: match (claims.vas, claims.act, claims.sid) {
                (Some(session), Some(act), None) => Some(ViewAsClaim { session, actor: act.sub }),
                // Access token thường phải mang phiên (`sid`): thiếu thì không kiểm được phiên đã đăng xuất
                // hay bị thu hồi chưa, nên không nhận (không còn đường "token cũ chỉ kiểm người dùng").
                (None, None, Some(_)) => None,
                _ => return Err(invalid_token()),
            },
        })
    }
}

/// HMAC đã nạp `signing_input`, với khoá ký của khách `tenant` dẫn từ `key` (xem đầu file).
/// Mục đích của khoá ký token "xem như": khoá riêng, dẫn xuất cả với khách mặc định — bản cũ của
/// chương trình (chạy song song lúc nâng cấp, hay quay về) kiểm bằng khoá access token nên không nhận nó, không bao
/// giờ đọc nó thành access token thường của người bị xem (ghi được).
const VIEW_AS_PURPOSE: &str = "auth.view_as_token";

/// HMAC cho token: token "xem như" (`view_as`) dùng khoá riêng, còn lại như [`mac`].
fn signer(
    key: &[u8],
    tenant: TenantId,
    view_as: bool,
    signing_input: &str,
) -> Result<HmacSha256, Error> {
    if !view_as {
        return mac(key, tenant, signing_input);
    }
    let mut derive = hmac(key)?;
    derive.update(format!("{VIEW_AS_PURPOSE}\0tenant\0{tenant}").as_bytes());
    let mut mac = hmac(&derive.finalize().into_bytes())?;
    mac.update(signing_input.as_bytes());
    Ok(mac)
}

fn mac(key: &[u8], tenant: TenantId, signing_input: &str) -> Result<HmacSha256, Error> {
    // Byte 0 ngăn cách: không ghép (mục đích, khách) khác nhau thành cùng một nhãn. Khách mặc định cũng dẫn xuất: khoá
    // ký không ký trực tiếp thứ gì, nên không có khách nào giữ "khoá gốc" của các khách khác.
    let mut derive = hmac(key)?;
    derive.update(format!("{PURPOSE}\0tenant\0{tenant}").as_bytes());
    let mut mac = hmac(&derive.finalize().into_bytes())?;
    mac.update(signing_input.as_bytes());
    Ok(mac)
}

fn hmac(key: &[u8]) -> Result<HmacSha256, Error> {
    <HmacSha256 as KeyInit>::new_from_slice(key)
        .map_err(|error| Error::internal(format!("hmac: {error}")))
}

fn decode_json<T: serde::de::DeserializeOwned>(part: &str) -> Result<T, Error> {
    let bytes = URL_SAFE_NO_PAD.decode(part).map_err(|_| invalid_token())?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_token())
}

pub(crate) fn invalid_token() -> Error {
    Error::unauthenticated(
        "auth.invalid_token",
        "The access token or API key is not valid. Sign in again, or use a valid API key.",
    )
}

/// Access token của một phiên đã đăng xuất hay bị thu hồi (đổi mật khẩu, thu hồi phiên, khoá tài
/// khoản): bị từ chối ngay, không chờ hết hạn.
pub(crate) fn session_ended() -> Error {
    Error::unauthenticated(
        "auth.session_ended",
        "This session has been signed out (signed out, revoked, or the password was changed). \
         Sign in again.",
    )
}

/// Băm SHA-256 của refresh token, để lưu. Database chỉ giữ bản băm: lộ bảng cũng
/// không dùng được token. Không cần Argon2 ở đây — token đã ngẫu nhiên 256 bit,
/// không đoán thử được như mật khẩu.
pub(crate) fn hash_refresh_token(token: &str) -> String {
    sha256(token)
}

/// Khách và phần thô của token một lần mà client gửi lại (refresh token, `mfa_token`, token
/// trong mail): token cấp ra mang khách bằng `autoxide_kernel::unstable::tenancy::link_token` (khách mặc
/// định giữ dạng cũ, khách khác `t<ID khách>.<phần thô>`), nên tra được ở database của đúng khách
/// TRƯỚC khi tra bản băm của phần thô — kể cả khi request tới tên miền chính không header
/// (`request` là `None`). `None`: token sai dạng, khách không có / không phục vụ được, hay khách
/// của request (header, tên miền) khác khách ghi trong token — bên gọi trả lỗi "token sai" như
/// thường.
pub(crate) async fn resolve<'t>(
    tenants: &TenantDirectory,
    request: Option<&TenantContext>,
    token: &'t str,
) -> Result<Option<(TenantContext, &'t str)>, Error> {
    let reason = &crate::cross_tenant::CREDENTIAL_TENANT;
    let Some((tenant, raw)) = tenants.resolve_link_token(reason, request, token).await? else {
        return Ok(None);
    };
    if request.is_some_and(|request| request.id() != tenant.id()) {
        return Ok(None);
    }
    Ok(Some((tenant, raw)))
}

#[cfg(test)]
mod tests;

/// Thử phá access token: khoá sinh ngẫu nhiên lúc chạy.
#[cfg(test)]
mod properties;

/// Dùng token một lần `raw` của `tokens` cho `purpose` trong một transaction ngắn của khách `tenant` (lệnh ghi lẻ, như
/// trước trên kết nối ghi): `None` khi token lạ, sai mục đích, hết hạn hay đã dùng.
pub(crate) async fn consume_once(
    tokens: &autoxide_kernel::unstable::tokens::OneTimeTokens,
    tenant: &TenantContext,
    purpose: &str,
    raw: &str,
) -> Result<Option<autoxide_kernel::unstable::tokens::Consumed>, Error> {
    let transaction = tenant.db().begin_write().await?;
    let consumed = tokens.consume(&transaction, tenant, purpose, raw).await?;
    transaction.commit().await?;
    Ok(consumed)
}
