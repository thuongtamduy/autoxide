//! Bảng OAuth trên lớp `db` của kernel. Khoá chính (`tenant_id`, `id`).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Client đăng ký động (RFC 7591), ở khách nền tảng (`auth_oauth_clients`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_clients", scope = tenant)]
pub(crate) struct ClientRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub client_id: String,
    pub client_name: String,
    /// JSON: danh sách `redirect_uris`.
    pub redirect_uris: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// Một lần người dùng duyệt một client (`auth_oauth_grants`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_grants", scope = tenant)]
pub(crate) struct GrantRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub user_id: Uuid,
    pub client_id: String,
    pub client_name: String,
    pub registration: String,
    pub redirect_uri: String,
    pub resource: String,
    pub code_challenge: String,
    /// Permission đã duyệt, cách nhau bằng dấu cách.
    pub scope: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    /// Grant cha khi grant này sinh từ đổi token (RFC 8693); `None`: do người duyệt.
    pub parent_grant_id: Option<Uuid>,
    /// Tên agent nhận token đổi (chưa tin, chỉ hiển thị).
    pub actor_name: Option<String>,
}

impl GrantRow {
    /// Danh sách permission đã duyệt.
    pub(crate) fn permissions(&self) -> Vec<String> {
        self.scope.split_whitespace().map(str::to_owned).collect()
    }
}

/// Mã, access token, refresh token của một grant: chỉ dấu vân tay (`auth_oauth_tokens`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_tokens", scope = tenant)]
pub(crate) struct TokenRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub grant_id: Uuid,
    pub kind: String,
    pub token_hash: String,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Dấu vết refresh token của một grant đã thu hồi (`auth_oauth_revoked_tokens`): chỉ băm, grant, đã dùng hay chưa;
/// giữ tới `expires_at` của chính token. Gửi lại một token đã dùng sau khi grant bị thu hồi là dấu hiệu bị đánh cắp.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_oauth_revoked_tokens", scope = tenant)]
pub(crate) struct RevokedTokenRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub grant_id: Uuid,
    pub token_hash: String,
    pub used: bool,
    pub expires_at: Timestamp,
}
