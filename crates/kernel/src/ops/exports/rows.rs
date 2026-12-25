//! The table of bulk export, built by the kernel's `m0011` and `m0012` (tenant level, in each tenant's database).

use std::collections::BTreeMap;

use serde_json::Value;
use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A row of `kernel_exports`: one run of an exporter.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_exports", scope = tenant)]
pub(crate) struct ExportRunRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Key of the exporter, `<module>.<kind>`.
    pub exporter: String,
    /// `queued`, `running`, `succeeded`, `failed`.
    pub status: String,
    pub created_by: Uuid,
    /// JSON: the filters given, by name; `None` without any. The values may be personal data: they live and go with this
    /// row, and are in no event, job or log.
    pub filters: Option<String>,
    /// The run of the job that owns the export now, and the name of its file: a job started again takes a new one, so
    /// an earlier one still running can neither end the export nor touch its file.
    pub attempt: Option<Uuid>,
    /// JSON: what the person reached when the file was started (`super::reach::Reach`), to hand the file out
    /// only to someone who still reaches all of it.
    pub reach: Option<String>,
    pub rows_written: i64,
    /// Bytes of the file, once made.
    pub file_size: Option<i64>,
    /// Why the run failed: an error code, the English template of its sentence and the values (JSON).
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub error_params: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    /// From this moment the file is refused, and the run and its file are deleted.
    pub expires_at: Timestamp,
}

impl ExportRunRow {
    /// The filters given, by name; `None` when what is stored cannot be read (not the same as "no filter").
    pub(crate) fn given_filters(&self) -> Option<BTreeMap<String, Value>> {
        serde_json::from_str(self.filters.as_deref().unwrap_or("{}")).ok()
    }
}
