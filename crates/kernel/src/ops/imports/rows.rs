//! Tables of bulk import, built by the kernel's `m0001` (tenant level, in each tenant's database): the runs, the
//! uploaded file in pieces, and the errors of rows.

use uuid::Uuid;

use crate::db::TenantKey;
use crate::time::Timestamp;

/// A row of `kernel_imports`: one run of an importer over one file.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_imports", scope = tenant)]
pub(crate) struct ImportRunRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Key of the importer, `<module>.<kind>`.
    pub importer: String,
    /// `uploading`, `queued`, `running`, `succeeded`, `failed`, `cancelled`.
    pub status: String,
    pub dry_run: bool,
    /// `csv` or `xlsx`.
    pub format: String,
    pub file_name: Option<String>,
    pub file_size: i64,
    /// JSON object: file header → declared column.
    pub mapping: String,
    pub created_by: Uuid,
    /// Data rows in the file, once counted.
    pub total_rows: Option<i64>,
    /// Data rows read and settled (checked, and written unless a dry run): where a resumed run goes on.
    pub rows_read: i64,
    pub rows_valid: i64,
    pub rows_failed: i64,
    pub rows_written: i64,
    /// Errors stored in `kernel_import_errors` (at most the limit).
    pub errors_stored: i64,
    /// Why the whole run failed: an error code.
    pub error_code: Option<String>,
    /// The English template of the reason (a sentence already filled in when `error_params` is `NULL`).
    pub error_message: Option<String>,
    /// JSON: the values of the template, pairs in order.
    pub error_params: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

/// A row of `kernel_import_chunks` (primary key: tenant, run, `seq`): one piece of the uploaded file, deleted when
/// the run ends.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_import_chunks", scope = tenant)]
pub(crate) struct ChunkRow {
    pub tenant_id: TenantKey,
    pub import_id: Uuid,
    pub seq: i32,
    pub data: Vec<u8>,
}

/// A row of `kernel_import_errors` (primary key: tenant, run, `seq`): one problem of one row of the file.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_import_errors", scope = tenant)]
pub(crate) struct ErrorRow {
    pub tenant_id: TenantKey,
    pub import_id: Uuid,
    /// Order of the error in the run (from 1).
    pub seq: i64,
    /// Row of the file (the header is row 1).
    pub row_number: i64,
    /// Declared column; `None`: the whole row.
    pub column_name: Option<String>,
    pub code: String,
    /// The English template of the problem (a sentence already filled in when `params` is `NULL`): rendered in the
    /// language of whoever reads it.
    pub message: String,
    /// JSON: the values of the template, pairs in order.
    pub params: Option<String>,
}
