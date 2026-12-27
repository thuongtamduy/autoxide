//! The views REST and MCP return: an importer, an import, an error of a row.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::CatalogImporter;
use super::message::StoredMessage;
use super::rows::{ErrorRow, ImportRunRow};
use crate::i18n::{Language, Translations};
use crate::time::Timestamp;

/// A column an importer reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImporterColumn)]
pub(crate) struct ColumnView {
    /// The header of the column in the file (or the target of `mapping`).
    #[schema(example = "title")]
    pub name: String,
    /// `text`, `integer`, `boolean`, `date` (`YYYY-MM-DD`), `timestamp` (RFC 3339) or `uuid`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Every row must have a value.
    pub required: bool,
    /// At most this many characters.
    pub max_length: Option<u32>,
    pub description: String,
}

/// An importer you may run: what it imports, the permission it needs, the columns it reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Importer)]
pub(crate) struct ImporterView {
    /// `<module>.<kind>`.
    #[schema(example = "notes.notes")]
    pub key: String,
    /// The module whose data it imports.
    pub module: String,
    pub description: String,
    /// The permission a person needs to start it.
    pub permission: String,
    pub columns: Vec<ColumnView>,
    /// Rows next to each other with the same value in this column are written together or not at all (the lines of one
    /// document); the file must keep them together. `null`: each row on its own.
    pub grouped_by: Option<String>,
}

impl From<&CatalogImporter> for ImporterView {
    fn from(found: &CatalogImporter) -> Self {
        let importer = &found.declared;
        ImporterView {
            key: importer.key().to_owned(),
            module: found.module.to_owned(),
            description: importer.description().to_owned(),
            permission: importer.permission().name().to_owned(),
            columns: importer
                .columns()
                .iter()
                .map(|column| ColumnView {
                    name: column.name().to_owned(),
                    kind: column.kind().as_str().to_owned(),
                    required: column.is_required(),
                    max_length: column.limit(),
                    description: column.description().to_owned(),
                })
                .collect(),
            grouped_by: importer.group_column().map(str::to_owned),
        }
    }
}

/// Why a whole import failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImportFailure)]
pub(crate) struct FailureView {
    pub code: String,
    /// What to fix, in the language of `Accept-Language`.
    pub message: String,
}

/// A bulk import: one importer over one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Import)]
pub(crate) struct ImportView {
    pub id: Uuid,
    #[schema(example = "notes.notes")]
    pub importer: String,
    /// `queued`, `running`, `succeeded` (every row was read; see `rows_failed`), `failed` (see `error`) or
    /// `cancelled`. `uploading` while the file is still arriving.
    #[schema(example = "succeeded")]
    pub status: String,
    /// Only checks the rows; nothing is written.
    pub dry_run: bool,
    /// `csv` or `xlsx`.
    pub format: String,
    pub file_name: Option<String>,
    /// Bytes of the file.
    pub file_size: i64,
    /// Header in the file → column of the importer.
    pub mapping: BTreeMap<String, String>,
    pub created_by: Uuid,
    /// Data rows in the file, once counted.
    pub total_rows: Option<i64>,
    /// Data rows read so far.
    pub rows_read: i64,
    /// Rows that passed every check.
    pub rows_valid: i64,
    /// Rows with at least one error (see `GET /kernel/imports/{id}/errors`).
    pub rows_failed: i64,
    /// Rows saved (0 for a dry run).
    pub rows_written: i64,
    /// Errors kept for download; past the limit (`AUTOXIDE_IMPORT_MAX_ERRORS`) more rows fail than errors are kept.
    pub errors_stored: i64,
    /// Why the whole run failed (`status` `failed`).
    pub error: Option<FailureView>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

impl ImportView {
    /// Run `row`, its failure told in `language`.
    pub(crate) fn new(row: ImportRunRow, translations: &Translations, language: Language) -> Self {
        let error = row.error_code.map(|code| {
            let sentence = StoredMessage {
                message: row.error_message.unwrap_or_default(),
                params: row.error_params,
            };
            let message = sentence.whole(&code, translations, language);
            FailureView { code, message }
        });
        ImportView {
            id: row.id,
            importer: row.importer,
            status: row.status,
            dry_run: row.dry_run,
            format: row.format,
            file_name: row.file_name,
            file_size: row.file_size,
            mapping: serde_json::from_str(&row.mapping).unwrap_or_default(),
            created_by: row.created_by,
            total_rows: row.total_rows,
            rows_read: row.rows_read,
            rows_valid: row.rows_valid,
            rows_failed: row.rows_failed,
            rows_written: row.rows_written,
            errors_stored: row.errors_stored,
            error,
            created_at: row.created_at,
            updated_at: row.updated_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

/// One problem of one row of an imported file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ImportRowError)]
pub(crate) struct ErrorView {
    /// The row in the file (the header is row 1).
    pub row: i64,
    /// The column of the importer; `null`: the whole row.
    pub column: Option<String>,
    #[schema(example = "required")]
    pub code: String,
    /// What to fix, in the language of `Accept-Language`.
    pub message: String,
}

impl ErrorView {
    /// Problem `row`, told in `language`.
    pub(crate) fn new(row: ErrorRow, translations: &Translations, language: Language) -> Self {
        let sentence = StoredMessage { message: row.message, params: row.params };
        let whole_row = row.column_name.is_none();
        ErrorView {
            row: row.row_number,
            message: sentence.of_row(&row.code, whole_row, translations, language),
            column: row.column_name,
            code: row.code,
        }
    }
}
