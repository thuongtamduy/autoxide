//! What a module implements for an exporter ([`ExportHandler`]), what it receives ([`ExportContext`]) and the rows it
//! gives back ([`ExportRow`]).

use std::collections::BTreeMap;

use uuid::Uuid;

use super::{ExportColumn, ExportFilters};
use crate::access::Principal;
use crate::error::Error;
use crate::imports::ColumnKind;
use crate::ops::imports::csv;
use crate::pagination::{Page, PageRequest};
use crate::tenancy::TenantContext;
use crate::time::{Date, Precision, Timestamp};

/// What a module implements for one of its exporters (registered with `StartContext::export_handler`).
///
/// The kernel asks for the first page, then for each next one with the `next_cursor` of the page before, until there is
/// none, in ascending order. Before each page it checks the person again; a run whose person lost the permission, their
/// account, the API key it was started with, or part of what they could see fails, and its file is not kept.
#[async_trait::async_trait]
pub trait ExportHandler: Send + Sync + 'static {
    /// One page of the rows [`ExportContext::principal`] may see, no more: call the same service function as the
    /// module's REST list, with that person, `page` and the values of [`ExportContext::filters`], and convert each item
    /// (`Page::map`). Mask what that list masks. A filter narrows what the person may see, it never replaces that check.
    /// A row created while the export runs may be missing.
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error>;
}

/// The run an exporter works for: the tenant, the person who started it, and the filters they gave.
#[derive(Debug, Clone)]
pub struct ExportContext {
    tenant: TenantContext,
    principal: Principal,
    export_id: Uuid,
    filters: ExportFilters,
}

impl ExportContext {
    pub(crate) fn new(
        tenant: TenantContext,
        principal: Principal,
        export_id: Uuid,
        filters: ExportFilters,
    ) -> Self {
        ExportContext { tenant, principal, export_id, filters }
    }

    pub fn tenant(&self) -> &TenantContext {
        &self.tenant
    }

    /// The person who started the run, with the permissions they had then and still had when the file was started. They
    /// are checked again before each page: losing any of them fails the run, and gaining one does not reach this file.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    pub fn export_id(&self) -> Uuid {
        self.export_id
    }

    /// The filters the person gave, checked against what the exporter declares; the same for every page of the run.
    pub fn filters(&self) -> &ExportFilters {
        &self.filters
    }
}

/// The value of one cell; `From` converts the usual types, and `Option` of them ([`Empty`](Self::Empty) for `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExportValue {
    Empty,
    Text(String),
    Integer(i64),
    Boolean(bool),
    Date(Date),
    Timestamp(Timestamp),
    Uuid(Uuid),
}

// Một macro cho mọi kiểu: `row.with("qty", 3)` và `row.with("qty", Some(3))` viết như nhau.
macro_rules! export_values {
    ($($from:ty => $variant:ident),+ $(,)?) => {$(
        impl From<$from> for ExportValue {
            fn from(value: $from) -> Self {
                ExportValue::$variant(value.into())
            }
        }
    )+};
}

export_values! {
    String => Text,
    &str => Text,
    i64 => Integer,
    i32 => Integer,
    u32 => Integer,
    bool => Boolean,
    Date => Date,
    Timestamp => Timestamp,
    Uuid => Uuid,
}

impl<T: Into<ExportValue>> From<Option<T>> for ExportValue {
    fn from(value: Option<T>) -> Self {
        value.map_or(ExportValue::Empty, Into::into)
    }
}

impl ExportValue {
    /// Whether a column of type `kind` takes this value.
    fn fits(&self, kind: ColumnKind) -> bool {
        match self {
            ExportValue::Empty => true,
            ExportValue::Text(_) => kind == ColumnKind::Text,
            ExportValue::Integer(_) => kind == ColumnKind::Integer,
            ExportValue::Boolean(_) => kind == ColumnKind::Boolean,
            ExportValue::Date(_) => kind == ColumnKind::Date,
            ExportValue::Timestamp(_) => kind == ColumnKind::Timestamp,
            ExportValue::Uuid(_) => kind == ColumnKind::Uuid,
        }
    }

    /// The cell in the file, in the form bulk import reads. Only text can hold a formula: a negative number stays a
    /// number.
    fn cell(&self) -> String {
        match self {
            ExportValue::Empty => String::new(),
            ExportValue::Text(text) => csv::cell(text),
            ExportValue::Integer(number) => number.to_string(),
            ExportValue::Boolean(value) => value.to_string(),
            ExportValue::Date(date) => date.to_string(),
            // Đủ phần lẻ của giây như database giữ (micro giây), đuôi `Z`.
            ExportValue::Timestamp(at) => at.to_rfc3339_opts(Precision::Micros, true),
            ExportValue::Uuid(id) => id.to_string(),
        }
    }
}

/// One row of the file, by declared column: `ExportRow::new().with("title", note.title).with("qty", 3)`. A column left
/// out is an empty cell; a column the exporter does not declare, or a value of another type, fails the run (a mistake in
/// the module).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportRow {
    values: BTreeMap<&'static str, ExportValue>,
}

impl ExportRow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets column `column`.
    #[must_use]
    pub fn with(mut self, column: &'static str, value: impl Into<ExportValue>) -> Self {
        self.values.insert(column, value.into());
        self
    }

    /// The CSV line of the row, its cells in the order of `columns`.
    pub(crate) fn line(mut self, columns: &[ExportColumn]) -> Result<String, Error> {
        let mut cells = Vec::with_capacity(columns.len());
        for column in columns {
            let value = self.values.remove(column.name()).unwrap_or(ExportValue::Empty);
            if !value.fits(column.kind()) {
                return Err(Error::internal(format!(
                    "an export handler gave column `{}` a value that is not of its type `{}`",
                    column.name(),
                    column.kind().as_str()
                )));
            }
            cells.push(value.cell());
        }
        if let Some((column, _)) = self.values.first_key_value() {
            return Err(Error::internal(format!(
                "an export handler gave a value for column `{column}`, which its exporter does not declare"
            )));
        }
        Ok(csv::joined(&cells))
    }
}
