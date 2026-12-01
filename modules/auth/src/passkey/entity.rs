//! Hai bảng passkey, bản ghi của lớp `db` (D-20261126-kernel-data-layer).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một passkey đã đăng ký (`auth_passkey`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_passkey", scope = tenant)]
pub(crate) struct PasskeyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub credential_id: Vec<u8>,
    pub user_handle: Vec<u8>,
    pub static_state: Vec<u8>,
    pub dynamic_state: Vec<u8>,
    pub name: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    /// Loại authenticator nó tự khai lúc đăng ký (D-272); `None` khi không biết.
    pub aaguid: Option<Uuid>,
}

/// Một nghi thức passkey đang dở (`auth_passkey_ceremony`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_passkey_ceremony", scope = tenant)]
pub(crate) struct CeremonyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Option<Uuid>,
    pub state: Vec<u8>,
    pub expires_at: Timestamp,
}
