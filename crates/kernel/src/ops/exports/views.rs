//! The views REST and MCP return: an exporter, an export.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use super::rows::ExportRunRow;
use super::{CatalogExporter, ExportFilter, FilterKind};
use crate::i18n::{Language, Translations};
use crate::ops::imports::message::StoredMessage;
use crate::time::Timestamp;

/// A column an exporter writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ExporterColumn)]
pub(crate) struct ColumnView {
    /// The header of the column in the file.
    #[schema(example = "title")]
    pub name: String,
    /// `text`, `integer`, `boolean`, `date` (`YYYY-MM-DD`), `timestamp` (RFC 3339) or `uuid`.
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
}

/// A filter an exporter takes; always optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ExporterFilter)]
pub(crate) struct FilterView {
    /// Its key in `filters` of `POST /kernel/exports`.
    #[schema(example = "status")]
    pub name: String,
    /// `text`, `uuid`, `choice` (one of `choices`), `date` (`YYYY-MM-DD`) or `boolean`.
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    /// `true`: give a list of 1 to 100 values; rows matching any of them are written.
    pub many: bool,
    /// The values a `choice` takes.
    pub choices: Option<Vec<String>>,
    /// Most characters of a `text`.
    pub max_length: Option<u32>,
    /// The date filter this one may not be earlier than: together they are a range.
    pub not_before: Option<String>,
}

impl From<&ExportFilter> for FilterView {
    fn from(filter: &ExportFilter) -> Self {
        let choices = match filter.kind() {
            FilterKind::Choice(choices) => {
                Some(choices.iter().map(|&code| code.to_owned()).collect())
            }
            _ => None,
        };
        FilterView {
            name: filter.name().to_owned(),
            kind: filter.kind().as_str().to_owned(),
            description: filter.description().to_owned(),
            many: filter.is_many(),
            choices,
            max_length: filter.limit(),
            not_before: filter.starts_at().map(str::to_owned),
        }
    }
}

/// An exporter you may run: what it exports, the permission it needs, the columns it writes, the filters it takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Exporter)]
pub(crate) struct ExporterView {
    /// `<module>.<kind>`.
    #[schema(example = "notes.notes")]
    pub key: String,
    /// The module whose data it exports.
    pub module: String,
    pub description: String,
    /// The permission a person needs to start it and to download its file.
    pub permission: String,
    pub columns: Vec<ColumnView>,
    /// The filters it takes; empty: it always writes every row you may see.
    pub filters: Vec<FilterView>,
}

impl From<&CatalogExporter> for ExporterView {
    fn from(found: &CatalogExporter) -> Self {
        let exporter = &found.declared;
        ExporterView {
            key: exporter.key().to_owned(),
            module: found.module.to_owned(),
            description: exporter.description().to_owned(),
            permission: exporter.permission().name().to_owned(),
            columns: exporter
                .columns()
                .iter()
                .map(|column| ColumnView {
                    name: column.name().to_owned(),
                    kind: column.kind().as_str().to_owned(),
                    description: column.description().to_owned(),
                })
                .collect(),
            filters: exporter.declared_filters().iter().map(FilterView::from).collect(),
        }
    }
}

/// Why an export failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ExportFailure)]
pub(crate) struct FailureView {
    pub code: String,
    /// What to fix, in the language of `Accept-Language`.
    pub message: String,
}

/// A bulk export: the rows of one exporter you could see, as a CSV file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = Export)]
pub(crate) struct ExportView {
    pub id: Uuid,
    #[schema(example = "notes.notes")]
    pub exporter: String,
    /// `queued`, `running`, `succeeded` (download the file) or `failed` (see `error`).
    #[schema(example = "succeeded")]
    pub status: String,
    pub created_by: Uuid,
    /// The filters given, by name (`{}`: none). They may hold personal data: `null` unless you started the export and still
    /// have the permission of its exporter, and always for an API key limited to chosen records or to one unit.
    pub filters: Option<BTreeMap<String, Value>>,
    /// Rows in the file so far.
    pub rows_written: i64,
    /// Bytes of the file, once made.
    pub file_size: Option<i64>,
    /// Why the export failed (`status` `failed`).
    pub error: Option<FailureView>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    /// The export and its file are deleted from this moment.
    pub expires_at: Timestamp,
}

impl ExportView {
    /// Run `row`, with its filters if `show_filters`, its failure told in `language`.
    pub(crate) fn new(
        row: ExportRunRow,
        show_filters: bool,
        translations: &Translations,
        language: Language,
    ) -> Self {
        let filters = if show_filters { row.given_filters() } else { None };
        let error = row.error_code.map(|code| {
            let sentence = StoredMessage {
                message: row.error_message.unwrap_or_default(),
                params: row.error_params,
            };
            let message = sentence.whole(&code, translations, language);
            FailureView { code, message }
        });
        ExportView {
            id: row.id,
            exporter: row.exporter,
            status: row.status,
            created_by: row.created_by,
            filters,
            rows_written: row.rows_written,
            file_size: row.file_size,
            error,
            created_at: row.created_at,
            updated_at: row.updated_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            expires_at: row.expires_at,
        }
    }
}
