//! Access token: JWT (RFC 7519) ký bằng HMAC-SHA256 (`HS256`).
//!
//! Token mang ID người dùng (`sub`), khách của người dùng (`tid`), phiên (`sid`), thời điểm
//! cấp (`iat`) và hết hạn (`exp`), bên cấp (`iss`). Thiếu `tid` hay `sid` (token "xem như" thì `vas` +
//! `act`, không `sid`) là token hỏng. Máy chủ kiểm chữ ký bằng khoá bí mật, không cần
//! hỏi database — nên token phải sống ngắn: nó không thu hồi được trước khi hết hạn.
//!
//! **Khoá ký theo khách:** khách mặc định ký bằng đúng khoá cấu hình
//! (`AUTOXIDE_AUTH_TOKEN_SECRET`); khách
//! khác ký bằng khoá dẫn xuất `HMAC-SHA256(khoá cấu hình, "auth.access_token\0tenant\0<id>")`,
//! cùng cách nhãn với `SecretKey::derive_for` của kernel. Khoá cấu hình không lấy từ `SecretKey`
//! nên dẫn xuất ở đây. Đổi `tid` của token sang khách khác mà giữ chữ ký thì chữ ký không khớp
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
use std::time::Duration;
use uuid::Uuid;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, TenantDirectory};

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
    key: Vec<u8>,
    /// Khoá cũ (`AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`): chỉ để KIỂM token ký trước khi đổi khoá.
    previous: Vec<Vec<u8>>,
    ttl: Duration,
}

// Tự viết `Debug` để khoá không bao giờ lọt vào log.
impl std::fmt::Debug for AccessTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokens").field("ttl", &self.ttl).finish_non_exhaustive()
    }
}

impl AccessTokens {
    pub(crate) fn new(key: Vec<u8>, ttl: Duration) -> Self {
        AccessTokens { key, previous: Vec::new(), ttl }
    }

    /// Nhận thêm token ký bằng các khoá cũ `previous` trong lúc đổi khoá: token mới vẫn
    /// ký bằng khoá hiện tại, nên đổi khoá không đăng xuất ai. Định dạng token không đổi (không
    /// thêm `kid`): token đang nằm ở client vẫn đọc được.
    pub(crate) fn with_previous(mut self, previous: Vec<Vec<u8>>) -> Self {
        self.previous = previous;
        self
    }

    /// Thời gian sống của một token.
    pub(crate) fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Cấp token cho người dùng `user` của khách `tenant`, tính từ `now`, thuộc phiên `session`
    /// (kèm lần xác thực gần nhất và mức của nó).
    pub(crate) fn issue(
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
        self.sign(tenant, &claims)
    }

    /// Token "xem như": `sub` = người bị xem `target`, `act.sub` = người xem `actor`, `vas` = phiên
    /// `session`, hết hạn lúc `expires_at` (không refresh token, không gia hạn).
    pub(crate) fn issue_view_as(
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
        self.sign(tenant, &claims)
    }

    fn sign(&self, tenant: TenantId, claims: &Claims) -> Result<String, Error> {
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(Error::internal)?);
        let signing_input = format!("{HEADER}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(
            signer(&self.key, tenant, claims.vas.is_some(), &signing_input)?
                .finalize()
                .into_bytes(),
        );
        Ok(format!("{signing_input}.{signature}"))
    }

    /// Kiểm `token` tại thời điểm `now`; hợp lệ thì trả (khách, ID người dùng). Khách đọc từ
    /// claim `tid` TRƯỚC khi kiểm chữ ký — để chọn khoá — rồi chữ ký phải khớp khoá của đúng khách
    /// đó: `tid` giả không qua được.
    pub(crate) fn verify(&self, token: &str, now: Timestamp) -> Result<Verified, Error> {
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
        let mut valid = false;
        for key in std::iter::once(&self.key).chain(&self.previous) {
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
    let mut mac = if tenant == DEFAULT_TENANT {
        hmac(key)?
    } else {
        // Byte 0 ngăn cách: không ghép (mục đích, khách) khác nhau thành cùng một nhãn.
        let mut derive = hmac(key)?;
        derive.update(format!("{PURPOSE}\0tenant\0{tenant}").as_bytes());
        hmac(&derive.finalize().into_bytes())?
    };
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
mod tests {
    use super::*;
    use autoxide_kernel::time::Duration as TimeSpan;

    fn tokens() -> AccessTokens {
        AccessTokens::new(b"0123456789abcdef0123456789abcdef".to_vec(), Duration::from_secs(900))
    }

    fn now() -> Timestamp {
        Timestamp::from_unix_seconds(1_800_000_000).unwrap()
    }

    fn stamp() -> crate::session::Stamp {
        crate::session::Stamp {
            id: Uuid::nil(),
            authenticated_at: now(),
            multi_factor: false,
            ends_at: now() + autoxide_kernel::time::Duration::from_days(365),
        }
    }

    pub(super) fn stamp_at(id: Uuid, at: Timestamp) -> crate::session::Stamp {
        crate::session::Stamp {
            id,
            authenticated_at: at,
            multi_factor: false,
            ends_at: at + autoxide_kernel::time::Duration::from_days(365),
        }
    }

    #[test]
    fn header_da_ma_hoa_dung() {
        assert_eq!(
            String::from_utf8(URL_SAFE_NO_PAD.decode(HEADER).unwrap()).unwrap(),
            r#"{"alg":"HS256","typ":"JWT"}"#
        );
    }

    /// Ký `claims` (JSON) bằng `key` như bản một khách cũ (khoá cấu hình, không theo khách).
    fn sign_with(key: &[u8], claims: &str) -> String {
        let payload = URL_SAFE_NO_PAD.encode(claims.as_bytes());
        let signing_input = format!("{HEADER}.{payload}");
        let mut mac = hmac(key).unwrap();
        mac.update(signing_input.as_bytes());
        format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn cap_roi_kiem_lai_duoc() {
        let user = Uuid::now_v7();
        let token = tokens().issue(DEFAULT_TENANT, user, now(), stamp()).unwrap();

        assert_eq!(token.split('.').count(), 3);
        assert_eq!(
            tokens().verify(&token, now()).map(|v| (v.tenant, v.user)).unwrap(),
            (DEFAULT_TENANT, user)
        );
        let (_, payload) = token.split_once('.').unwrap();
        let claims: Claims = decode_json(payload.split_once('.').unwrap().0).unwrap();
        assert_eq!(claims.tid, Some(DEFAULT_TENANT.as_uuid()));
    }

    /// Khách khác ký bằng khoá riêng; đổi `tid` mà giữ chữ ký thì bị từ chối; token thiếu `tid` hay
    /// thiếu `sid` bị từ chối.
    #[test]
    fn khoa_theo_khach_va_token_cu() {
        let other = TenantId::from_uuid(Uuid::now_v7());
        let user = Uuid::now_v7();
        let token = tokens().issue(other, user, now(), stamp()).unwrap();
        assert_eq!(
            tokens().verify(&token, now()).map(|v| (v.tenant, v.user)).unwrap(),
            (other, user)
        );
        // Khoá của khách khác khác khoá cấu hình: cùng nội dung, khác chữ ký.
        let in_default = tokens().issue(DEFAULT_TENANT, user, now(), stamp()).unwrap();
        assert_ne!(token.rsplit_once('.').unwrap().1, in_default.rsplit_once('.').unwrap().1);

        // `tid` đổi sang khách mặc định (hay khách khác), chữ ký giữ nguyên.
        let signature = token.rsplit_once('.').unwrap().1;
        for tid in [DEFAULT_TENANT, TenantId::from_uuid(Uuid::now_v7())] {
            let claims = format!(
                r#"{{"iss":"autoxide","sub":"{user}","tid":"{tid}","iat":0,"exp":9999999999}}"#
            );
            let forged =
                format!("{HEADER}.{}.{signature}", URL_SAFE_NO_PAD.encode(claims.as_bytes()));
            assert_eq!(tokens().verify(&forged, now()).unwrap_err().code(), "auth.invalid_token");
        }

        // Token không `tid` (ký bằng khoá cấu hình), hay không `sid` (không kiểm được phiên): bị từ chối,
        // phiên bản 0.x không giữ đường token cũ.
        let legacy = sign_with(
            b"0123456789abcdef0123456789abcdef",
            &format!(
                r#"{{"iss":"autoxide","sub":"{user}","sid":"{}","iat":0,"exp":9999999999}}"#,
                Uuid::now_v7()
            ),
        );
        assert_eq!(tokens().verify(&legacy, now()).unwrap_err().code(), "auth.invalid_token");
        let sessionless = tokens()
            .sign(
                other,
                &Claims {
                    iss: ISSUER.to_owned(),
                    sub: user,
                    tid: Some(other.as_uuid()),
                    iat: 0,
                    exp: 9_999_999_999,
                    auth_time: None,
                    sid: None,
                    acr: None,
                    act: None,
                    vas: None,
                },
            )
            .unwrap();
        assert_eq!(tokens().verify(&sessionless, now()).unwrap_err().code(), "auth.invalid_token");

        // Token "xem như" không được mang `sid`, và phải có đủ cả `vas` lẫn `act`.
        let claims = |sid, act, vas| Claims {
            iss: ISSUER.to_owned(),
            sub: user,
            tid: Some(other.as_uuid()),
            iat: 0,
            exp: 9_999_999_999,
            auth_time: None,
            sid,
            acr: None,
            act,
            vas,
        };
        let id = Some(Uuid::now_v7());
        let actor = Some(ActClaim { sub: Uuid::now_v7() });
        for broken in [claims(id, actor, id), claims(None, None, id), claims(None, actor, None)] {
            let token = tokens().sign(other, &broken).unwrap();
            assert_eq!(tokens().verify(&token, now()).unwrap_err().code(), "auth.invalid_token");
        }
        let view_as = tokens().sign(other, &claims(None, actor, id)).unwrap();
        assert!(tokens().verify(&view_as, now()).unwrap().view_as.is_some());
    }

    #[test]
    fn het_han_thi_bao_rieng() {
        let token = tokens().issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).unwrap();

        let still_valid = tokens().verify(&token, now() + TimeSpan::from_secs(899));
        let expired = tokens().verify(&token, now() + TimeSpan::from_secs(900));

        assert!(still_valid.is_ok());
        assert_eq!(expired.unwrap_err().code(), "auth.token_expired");
    }

    fn keyed(key: &[u8]) -> AccessTokens {
        AccessTokens::new(key.to_vec(), Duration::from_secs(900))
    }

    const OLD: &[u8] = b"old-key-old-key-old-key-old-key!";
    const NEW: &[u8] = b"new-key-new-key-new-key-new-key!";

    /// Đổi khoá: token ký bằng khoá cũ vẫn hợp lệ khi khoá cũ nằm trong danh sách chuyển tiếp — ở
    /// khách mặc định lẫn khách khác (khoá dẫn theo khách).
    #[test]
    fn token_ky_bang_khoa_cu_van_hop_le_trong_chuyen_tiep() {
        let user = Uuid::now_v7();
        let other = TenantId::from_uuid(Uuid::now_v7());
        let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
        for tenant in [DEFAULT_TENANT, other] {
            let old = keyed(OLD).issue(tenant, user, now(), stamp()).unwrap();
            assert_eq!(
                rotated.verify(&old, now()).map(|v| (v.tenant, v.user)).unwrap(),
                (tenant, user)
            );
            // Bỏ khoá cũ khỏi danh sách thì token cũ hết hiệu lực.
            assert_eq!(keyed(NEW).verify(&old, now()).unwrap_err().code(), "auth.invalid_token");
        }
    }

    #[test]
    fn token_ky_bang_khoa_la_bi_tu_choi() {
        let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
        let stranger = keyed(b"someone-elses-key-someone-elses!").issue(
            DEFAULT_TENANT,
            Uuid::now_v7(),
            now(),
            stamp(),
        );
        assert_eq!(
            rotated.verify(&stranger.unwrap(), now()).unwrap_err().code(),
            "auth.invalid_token"
        );
    }

    #[test]
    fn token_moi_ky_bang_khoa_moi() {
        let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
        let token = rotated.issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).unwrap();
        assert!(keyed(NEW).verify(&token, now()).is_ok());
        assert!(keyed(OLD).verify(&token, now()).is_err());
    }

    #[test]
    fn sai_khoa_sua_noi_dung_hay_hong_deu_bi_tu_choi() {
        let token = tokens().issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).unwrap();
        let other_key = AccessTokens::new(
            b"another-key-another-key-another!!".to_vec(),
            Duration::from_secs(900),
        );
        let (signing_input, signature) = token.rsplit_once('.').unwrap();
        let (_, payload) = signing_input.split_once('.').unwrap();
        // Đổi `sub` sang người khác mà giữ chữ ký cũ.
        let forged_claims =
            format!(r#"{{"iss":"autoxide","sub":"{}","iat":0,"exp":9999999999}}"#, Uuid::now_v7());
        let forged =
            format!("{HEADER}.{}.{signature}", URL_SAFE_NO_PAD.encode(forged_claims.as_bytes()));
        // Token "không chữ ký" kiểu `alg: none`.
        let none_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
        let unsigned = format!("{none_header}.{payload}.");

        for bad in [
            other_key.issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).unwrap(),
            forged,
            unsigned,
            format!("{token}.extra"),
            "not-a-token".to_owned(),
            String::new(),
        ] {
            let error = tokens().verify(&bad, now()).unwrap_err();
            assert_eq!(error.code(), "auth.invalid_token", "{bad}");
        }
    }

    #[test]
    fn refresh_token_ngau_nhien_va_bam_on_dinh() {
        let first = random_token(32).unwrap();
        let second = random_token(32).unwrap();

        assert_eq!(first.len(), 43);
        assert_ne!(first, second);
        assert_eq!(hash_refresh_token(&first), hash_refresh_token(&first));
        assert_ne!(hash_refresh_token(&first), first);
    }

    #[test]
    fn debug_khong_in_khoa() {
        assert!(!format!("{:?}", tokens()).contains("0123456789"));
    }
}

/// Thử phá access token: khoá sinh ngẫu nhiên lúc chạy.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    fn tenant() -> impl Strategy<Value = TenantId> {
        prop_oneof![
            Just(DEFAULT_TENANT),
            any::<u128>().prop_map(|id| TenantId::from_uuid(Uuid::from_u128(id)))
        ]
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    proptest! {
        #[test]
        fn cap_roi_kiem_lai_ra_dung_khach_va_nguoi_dung(
            key in proptest::collection::vec(any::<u8>(), 32..64),
            tenant in tenant(),
            user in any::<u128>(),
            session in any::<u128>(),
            now in 1_000_000_000i64..4_000_000_000,
        ) {
            let tokens = AccessTokens::new(key, Duration::from_secs(900));
            let (user, session) = (Uuid::from_u128(user), Uuid::from_u128(session));
            let token = tokens.issue(tenant, user, at(now), super::tests::stamp_at(session, at(now))).unwrap();
            let verified = tokens.verify(&token, at(now + 899)).unwrap();
            prop_assert_eq!((verified.tenant, verified.user, verified.session), (tenant, user, Some(session)));
            // Hết hạn đúng lúc `exp`.
            let expired = tokens.verify(&token, at(now + 900)).unwrap_err();
            prop_assert_eq!(expired.code(), "auth.token_expired");
        }

        #[test]
        fn sua_mot_ky_tu_hay_khoa_khac_thi_tu_choi(
            key in proptest::collection::vec(any::<u8>(), 32..64),
            other in proptest::collection::vec(any::<u8>(), 32..64),
            tenant in tenant(),
            index in any::<proptest::sample::Index>(),
            replacement in proptest::char::range('-', 'z'),
        ) {
            let tokens = AccessTokens::new(key.clone(), Duration::from_secs(900));
            let now = at(1_800_000_000);
            let token = tokens.issue(tenant, Uuid::nil(), now, super::tests::stamp_at(Uuid::nil(), now)).unwrap();
            if other != key {
                prop_assert!(AccessTokens::new(other, Duration::from_secs(900)).verify(&token, now).is_err());
            }
            let mut chars: Vec<char> = token.chars().collect();
            let at_index = index.index(chars.len());
            prop_assume!(chars[at_index] != replacement);
            chars[at_index] = replacement;
            let tampered: String = chars.into_iter().collect();
            prop_assert!(tokens.verify(&tampered, now).is_err(), "{tampered}");
        }

        #[test]
        fn chuoi_bat_ky_khong_panic(token in "\\PC{0,300}|[A-Za-z0-9_-]{0,40}\\.[A-Za-z0-9_-]{0,80}\\.[A-Za-z0-9_-]{0,50}") {
            let tokens = AccessTokens::new(vec![7; 32], Duration::from_secs(900));
            prop_assert!(tokens.verify(&token, at(1_800_000_000)).is_err());
        }

        #[test]
        fn khoa_cu_van_kiem_duoc_trong_luc_doi_khoa(
            old in proptest::collection::vec(any::<u8>(), 32..64),
            new in proptest::collection::vec(any::<u8>(), 32..64),
            tenant in tenant(),
        ) {
            let now = at(1_800_000_000);
            let token = AccessTokens::new(old.clone(), Duration::from_secs(900))
                .issue(tenant, Uuid::nil(), now, super::tests::stamp_at(Uuid::nil(), now))
                .unwrap();
            let rotated = AccessTokens::new(new, Duration::from_secs(900)).with_previous(vec![old]);
            prop_assert_eq!(rotated.verify(&token, now).unwrap().tenant, tenant);
        }
    }
}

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
