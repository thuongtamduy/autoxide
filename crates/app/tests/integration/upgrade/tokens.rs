//! Token của bản cũ sau khi nâng: người dùng không bị đăng xuất vì nâng cấp. Tuỳ bản cũ ký access token thế nào mà
//! access token cũ dùng được ngay, hay phải đổi refresh token cũ một lần (như client làm khi access token hết hạn).

use super::*;

/// Bản phát hành cuối còn ký access token của khách mặc định thẳng bằng khoá ký. Từ bản sau, mọi khách (kể cả khách
/// mặc định) ký bằng khoá dẫn xuất theo khách, nên access token các bản tới đây cấp bị bản mới từ chối đúng một lần
/// (`changelog.d/auth-default-tenant-token-key.security.md`): client đổi refresh token như thường lệ.
const LAST_DIRECT_SIGNING: (u64, u64, u64) = (0, 0, 8);

/// Access token và refresh token dùng tiếp ở bản mới, từ cặp token `old_access` / `old_refresh` bản cũ cấp.
///
/// - Bản cũ ≤ `LAST_DIRECT_SIGNING`: access token cũ bị từ chối đúng `auth.invalid_token`; refresh token cũ đổi được
///   ra cặp token mới, và access token mới gọi được `/auth/me`. Trả cặp mới (refresh token cũ đã dùng, không gửi lại).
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
    let body = json!({"refresh_token": old_refresh});
    let refreshed = api.post("/api/v1/auth/refresh", None, body).await;
    assert_eq!(refreshed.status, 200, "old refresh token after the upgrade: {}", refreshed.body);
    let data = &refreshed.body["data"];
    let access = data["access_token"].as_str().unwrap().to_owned();
    let refresh = data["refresh_token"].as_str().unwrap().to_owned();
    let me = api.get("/api/v1/auth/me", &access).await;
    assert_eq!(me.status, 200, "access token refreshed after the upgrade: {}", me.body);
    (access, refresh)
}
