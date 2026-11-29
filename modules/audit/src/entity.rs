//! Record của bảng `audit_entry` và `audit_chain` (lớp `db` của kernel).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng audit log.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_entry", scope = tenant)]
pub(crate) struct AuditEntry {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách của event (bước 33): mỗi khách một chuỗi băm.
    pub tenant_id: TenantKey,
    pub module: String,
    pub action: String,
    pub actor_user_id: Option<Uuid>,
    pub actor_api_key_id: Option<Uuid>,
    pub actor_kind: Option<String>,
    pub subject: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub details: Option<String>,
    pub occurred_at: Timestamp,
    pub recorded_at: Timestamp,
    /// Vị trí trong chuỗi băm (D-183). Có ở mọi dòng sau migration `m0004`.
    pub sequence: Option<i64>,
    pub payload_hash: Option<String>,
    pub chain_hash: Option<String>,
}

/// Bảng `audit_chain`: mỗi khách một dòng (`name` = [`HEAD`](crate::chain::HEAD)) giữ số thứ tự và mã băm của dòng
/// cuối trong chuỗi của khách. Khoá chính là (`tenant_id`, `name`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "audit_chain", scope = tenant)]
pub(crate) struct ChainHead {
    pub tenant_id: TenantKey,
    pub name: String,
    pub sequence: i64,
    pub hash: String,
}
