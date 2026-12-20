//! Token qua lần nâng cấp: người dùng không bị đăng xuất vì nâng cấp, chạy song song hai bản hay lùi bản. Tuỳ bản cũ ký
//! access token thế nào mà access token của bản bên kia dùng được ngay, hay client phải đổi refresh token một lần (như
//! khi access token hết hạn).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{KeyInit as _, Mac as _};

use super::*;

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// Bản phát hành cuối còn ký access token của khách mặc định thẳng bằng khoá ký. Từ bản sau, mọi khách (kể cả khách
/// mặc định) ký bằng khoá dẫn xuất theo khách (`changelog.d/auth-default-tenant-token-key.security.md`), nên giữa bản
/// tới đây và bản mới, access token bản này cấp bị bản kia từ chối: client đổi refresh token như thường lệ.
const LAST_DIRECT_SIGNING: (u64, u64, u64) = (0, 0, 8);

/// Access token và refresh token dùng tiếp ở bản mới, từ cặp token `old_access` / `old_refresh` bản cũ cấp.
///
/// - Bản cũ ≤ `LAST_DIRECT_SIGNING`: access token cũ bị từ chối đúng `auth.invalid_token`, còn chính phần thân của nó
///   ký lại bằng khoá bản mới thì được nhận (bản mới vẫn dùng `AUTOXIDE_AUTH_TOKEN_SECRET` và đọc được claim của bản
///   cũ: chỉ cách dẫn khoá đổi). Refresh token cũ đổi được ra cặp token mới, và access token mới gọi được `/auth/me`.
///   Trả cặp mới (refresh token cũ đã dùng, không gửi lại).
/// - Bản cũ sau đó: access token cũ dùng được ngay. Trả lại chính cặp cũ (refresh token cũ chưa dùng).
pub(super) async fn tokens_after_upgrade(
    api: &Api,
    old_version: (u64, u64, u64),
    old_access: &str,
    old_refresh: &str,
) -> (String, String) {
    let probe = api.get("/api/v1/auth/me", old_access).await;
    if old_version > LAST_DIRECT_SIGNING {
        assert_eq!(probe.status, 200, "old access token after the upgrade: {}", probe.body);
        return (old_access.to_owned(), old_refresh.to_owned());
    }
    assert_eq!(
        probe.status, 401,
        "old access token signed with the signing key itself: {}",
        probe.body
    );
    assert_eq!(probe.body["code"], "auth.invalid_token", "{}", probe.body);
    let resigned = api.get("/api/v1/auth/me", &resigned(old_access)).await;
    assert_eq!(
        resigned.status, 200,
        "old access token signed again with the derived key: {}",
        resigned.body
    );
    refreshed(api, old_refresh, "after the upgrade").await
}

/// Bản cũ (chạy song song, hay vừa lùi về) nhận phiên mà bản mới cấp cặp token `new_access` / `new_refresh`.
///
/// - Bản cũ ≤ `LAST_DIRECT_SIGNING`: nó từ chối access token bản mới đúng `auth.invalid_token`; refresh token bản mới
///   đổi được ở nó, và access token nó cấp gọi được `/auth/me`. Dùng `new_refresh` (không gửi lại sau đó).
/// - Bản cũ sau đó: access token bản mới dùng được ngay.
pub(super) async fn assert_old_release_keeps_session(
    api: &Api,
    old_version: (u64, u64, u64),
    new_access: &str,
    new_refresh: &str,
) {
    let probe = api.get("/api/v1/auth/me", new_access).await;
    if old_version > LAST_DIRECT_SIGNING {
        assert_eq!(probe.status, 200, "the old release with a new access token: {}", probe.body);
        return;
    }
    assert_eq!(probe.status, 401, "the old release with a new access token: {}", probe.body);
    assert_eq!(probe.body["code"], "auth.invalid_token", "{}", probe.body);
    refreshed(api, new_refresh, "on the old release").await;
}

/// Đổi `refresh` ở `api` (đòi 200), kiểm access token vừa cấp gọi được `/auth/me`; trả cặp token mới.
pub(super) async fn refreshed(api: &Api, refresh: &str, when: &str) -> (String, String) {
    let answer = api.post("/api/v1/auth/refresh", None, json!({"refresh_token": refresh})).await;
    assert_eq!(answer.status, 200, "refresh token {when}: {}", answer.body);
    let data = &answer.body["data"];
    let access = data["access_token"].as_str().unwrap().to_owned();
    let refresh = data["refresh_token"].as_str().unwrap().to_owned();
    let me = api.get("/api/v1/auth/me", &access).await;
    assert_eq!(me.status, 200, "access token refreshed {when}: {}", me.body);
    (access, refresh)
}

/// `token` (`header.payload.chữ ký`) với chữ ký làm lại bằng khoá bản mới dùng cho khách `tid` của nó: HMAC-SHA256 với
/// khoá `HMAC-SHA256(TOKEN_SECRET, "auth.access_token\0tenant\0<tid>")`, như `modules/auth/src/token.rs`. Claim giữ
/// nguyên, trừ `exp` đặt lại 10 phút từ lúc ký: từ lần đăng nhập ở bản cũ tới đây (sao lưu, nâng, khởi động) token có
/// thể đã hết hạn.
fn resigned(token: &str) -> String {
    let (header, rest) = token.split_once('.').unwrap();
    let (payload, _) = rest.split_once('.').unwrap();
    let mut claims: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap();
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    claims["exp"] = json!(now + 600);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
    let signing_input = format!("{header}.{payload}");
    let tenant = claims["tid"].as_str().unwrap();
    let mut derive = HmacSha256::new_from_slice(TOKEN_SECRET.as_bytes()).unwrap();
    derive.update(format!("auth.access_token\0tenant\0{tenant}").as_bytes());
    let mut mac = HmacSha256::new_from_slice(&derive.finalize().into_bytes()).unwrap();
    mac.update(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}
