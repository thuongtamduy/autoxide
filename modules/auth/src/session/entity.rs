//! Bảng `auth_refresh_token` trên lớp `db` của kernel.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một refresh token (đã băm) của một phiên đăng nhập; các token cùng `family_id` là một phiên.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_refresh_token", scope = tenant)]
pub(crate) struct RefreshTokenRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng.
    pub tenant_id: TenantKey,
    pub family_id: Uuid,
    pub user_id: Uuid,
    pub token_hash: String,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// Header `User-Agent` lúc đăng nhập (cắt ở 255 ký tự); `None` với phiên cũ.
    pub user_agent: Option<String>,
    /// Lúc phiên (họ token) bắt đầu; `None` với phiên tạo trước m0015.
    pub session_started_at: Option<Timestamp>,
    /// Cách mở phiên (`password`, `password_and_mfa`, `passkey`, `password_change`); `None` với
    /// phiên tạo trước m0024.
    pub sign_in_method: Option<String>,
    /// Quốc gia gần đúng (ISO 3166-1 hai chữ) từ header của proxy tin cậy, khi có.
    pub country: Option<String>,
    /// Lần đăng nhập hay xác nhận lại gần nhất của phiên; `None`: lúc phiên bắt đầu.
    pub authenticated_at: Option<Timestamp>,
    /// Lần xác thực đó có yếu tố thứ hai hay passkey (`mfa`) hay không (`pwd`, `None`) — `acr` của RFC 9470.
    pub authenticated_acr: Option<String>,
    /// Phiên kết thúc vì người giữ chính token này đăng xuất (`logout`): gửi lại token đã thu hồi khi đó là vô hại (tab
    /// cũ), không cảnh báo. Thu hồi theo đường khác (danh sách phiên, đổi mật khẩu, quản trị viên…) để `false`.
    pub signed_out: bool,
}
