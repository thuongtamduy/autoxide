//! Bảng `auth_totp` và `auth_recovery_code`: bản ghi của lớp `db`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng của `auth_totp`: secret TOTP (đã mã hoá) của một người dùng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_totp", scope = tenant)]
pub(crate) struct TotpRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub secret: String,
    pub confirmed_at: Option<Timestamp>,
    pub last_used_step: Option<i64>,
    pub created_at: Timestamp,
    /// Số lần nhập sai lớp thứ hai liên tiếp (`guard`).
    pub failed_attempts: i32,
    /// Không kiểm mã nào tới lúc này (`guard`).
    pub locked_until: Option<Timestamp>,
}

/// Một dòng của `auth_recovery_code`: SHA-256 của một mã khôi phục.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_recovery_code", scope = tenant)]
pub(crate) struct RecoveryCodeRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub code_hash: String,
    pub used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
