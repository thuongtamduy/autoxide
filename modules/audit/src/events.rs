//! Event module `audit` phát: đã xuất nhật ký audit, và chuỗi băm của khách hỏng. Đọc / xuất audit log là xử lý dữ liệu
//! của mọi module, nên lần xuất phải để lại dấu vết (ai, bộ lọc, bao nhiêu dòng). Event đi qua outbox như mọi module, rồi
//! chính bộ ghi của `audit` nối nó vào chuỗi băm — dấu vết chống sửa như mọi dòng khác.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// The filters an export used; `null`: not filtered by it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ExportFilter {
    pub actor_user_id: Option<Uuid>,
    pub subject: Option<String>,
    pub action: Option<String>,
    pub module: Option<String>,
    pub actor_kind: Option<String>,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Payload of `audit.log_exported`.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct LogExported {
    /// The filters of the export.
    pub filter: ExportFilter,
    /// `ndjson` or `csv`.
    pub format: String,
    /// Number of entries in the file.
    pub entries: u64,
}

impl Event for LogExported {
    const NAME: &'static str = "audit.log_exported";
}

/// Payload of `audit.chain_broken`: only where and when; the reason is in the result of the check.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ChainBroken {
    /// Position in the chain of the first entry that does not match.
    pub broken_sequence: Option<i64>,
    /// When the check that found it finished.
    pub checked_at: Timestamp,
}

impl Event for ChainBroken {
    const NAME: &'static str = "audit.chain_broken";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<LogExported>(
            "Someone exported the audit log (`GET /api/v1/audit/export`): the filters, the file format and the \
             number of entries; the actor is who exported it.",
        )
        .about_tenant(),
        EventInfo::of::<ChainBroken>(
            "A check found the hash chain of the tenant's audit log broken: an entry was changed, removed or inserted \
             outside the server. Recorded when it is first found, and again only when an earlier entry breaks too or the \
             chain breaks after a check found it intact. See `GET /api/v1/audit/verification`.",
        )
        .about_tenant(),
    ]
}
