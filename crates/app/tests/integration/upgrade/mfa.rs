//! MFA của quản trị viên trong test nâng cấp: role `admin` đòi MFA từ `auth/m0011`, nên tuỳ bản cũ đã có quy định đó
//! chưa mà quản trị viên bật TOTP ở bản cũ hay sau khi nâng.

use super::*;

/// Migration đặt `requires_mfa` cho role `admin`: từ bản có nó, quản trị viên phải bật MFA mới có quyền.
const ADMIN_MFA_MIGRATION: &str = "auth/m0011_admin_requires_mfa";

/// Bản cũ đã có quy định "role `admin` đòi MFA" chưa: so phiên bản bản cũ với bản đầu tiên chứa migration đó trong
/// bảng phát hành (`crates/app/migration-releases.json`; chưa có trong bảng là chưa phát hành, bản cũ nào cũng chưa có).
/// Đã có thì quản trị viên bật TOTP ngay ở bản cũ; chưa có thì bản đã nâng từ chối tới khi bật
/// (`assert_mfa_enrollment_required`).
pub(super) fn old_requires_admin_mfa(old_version: (u64, u64, u64)) -> bool {
    let releases: Value =
        serde_json::from_str(include_str!("../../../migration-releases.json")).unwrap();
    releases["introduced"][ADMIN_MFA_MIGRATION]
        .as_str()
        .is_some_and(|first| old_version >= parse_version(first))
}

/// Quản trị viên chưa bật MFA: máy chủ (đã có quy định "role `admin` đòi MFA") từ chối quyền của role.
pub(super) async fn assert_mfa_enrollment_required(api: &Api, token: &str) {
    let refused = api.get("/api/v1/auth/roles", token).await;
    assert_eq!(refused.status, 403, "admin without two-step sign-in: {}", refused.body);
    assert_eq!(refused.body["code"], "mfa_enrollment_required", "{}", refused.body);
}

impl Api {
    /// Mã TOTP cho lần dùng kế tiếp: bước hiện tại, hay bước sau bước vừa dùng (máy chủ nhận lệch một bước). Hai bước
    /// liền đã dùng hết trong 30 giây này: chờ tới bước sau, như người thật chờ ứng dụng ra mã mới (tối đa 30 giây).
    pub(super) async fn totp_code(&self) -> String {
        let step_now = || {
            u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap() / 30
        };
        let wanted =
            self.totp.lock().unwrap().as_ref().expect("two-step sign-in is not on yet").1 + 1;
        while wanted > step_now() + 1 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let mut totp = self.totp.lock().unwrap();
        let (secret, last) = totp.as_mut().unwrap();
        let step = step_now().max(wanted);
        *last = step;
        let bytes = totp_rs::Secret::try_from_base32(secret.as_str()).unwrap().as_bytes().to_vec();
        totp_rs::Builder::new().with_secret(bytes).build().unwrap().generate(step * 30).to_string()
    }

    /// Bật TOTP cho quản trị viên cầm `token` (`POST /me/mfa/totp` rồi `/confirm`), như người thật sau khi nâng: role
    /// `admin` đòi MFA. Mã xác nhận dùng bước hiện tại; lần đăng nhập ngay sau lấy bước kế (máy chủ nhận lệch một bước).
    pub(super) async fn turn_on_totp(&self, token: &str) {
        let body = json!({"current_password": PASSWORD});
        let setup = self.post("/api/v1/auth/me/mfa/totp", Some(token), body).await;
        assert_eq!(setup.status, 200, "turn on TOTP: {}", setup.body);
        let secret = setup.body["data"]["secret"].as_str().unwrap().to_owned();
        let now =
            u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap() / 30;
        *self.totp.lock().unwrap() = Some((secret, now - 1));
        let body = json!({"code": self.totp_code().await});
        let confirmed = self.post("/api/v1/auth/me/mfa/totp/confirm", Some(token), body).await;
        assert_eq!(confirmed.status, 200, "confirm TOTP: {}", confirmed.body);
    }
}
