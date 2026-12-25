//! Bulk export: one shared way for every module to hand out its rows as a CSV file, built in the background. The
//! counterpart of bulk import ([`crate::imports`]): columns of the same names and types make a file that imports again.
//!
//! - **Declared statically**: a module lists its exporters in `Manifest::exporters` ([`Exporter`]: key
//!   `<module>.<kind>`, an English description, the permission the person exporting needs, the columns with their type).
//!   The part that needs the module's service is registered at `start` with `StartContext::export_handler`: an
//!   [`ExportHandler`] reads one page of rows as the person exporting — through the same service functions REST calls.
//! - **Filters**: an exporter may take some ([`ExportFilter`]); the kernel checks the values a person gives and hands them to
//!   the handler ([`ExportFilters`]). They narrow the file, and never decide what the person may see.
//! - **A run** (`kernel_exports`, tenant level): created by `POST /api/v1/kernel/exports` or the MCP tool
//!   `create_export`. A job (`kernel.run_export`) reads page after page, checking the person again before each, and
//!   streams the file into the program's file storage under the tenant's own prefix (`row-exports/<run>/<attempt>.csv`). A
//!   job run again after a crash writes a new file from the start.
//! - **Formulas**: a text cell a spreadsheet would run as a formula gets a `'` in front; bulk import takes it off again.
//! - **Who gets the file**: only the person who started the run, while they still reach everything they reached when it was
//!   started ([`reach`]). `kernel.exports.manage` lists and deletes the tenant's runs, never downloads them.
//! - **How long**: `AUTOXIDE_EXPORT_RETENTION_DAYS`, then the run and its file are deleted; sooner when the person deletes
//!   it, when their account is deleted, or when the tenant is split or merged. Starting, finishing, downloading and
//!   deleting record events (`kernel.export_*`) the audit log keeps.

use crate::access::Permission;
use crate::imports::ColumnKind;
use crate::ops::bulk::{Declared, Found, Registry, problems_of};

mod clean;
mod files;
mod filter;
mod handler;
mod personal;
mod reach;
mod relocation;
mod rest;
pub(crate) mod rows;
mod run;
mod service;
mod tools;
mod views;
mod wiring;

#[cfg(test)]
mod tests;

pub(crate) use clean::CLEAN_EXPORT_FILES;
pub use filter::{ExportFilter, ExportFilters, FilterKind};
pub use handler::{ExportContext, ExportHandler, ExportRow, ExportValue};
pub(crate) use personal::WithExports;
pub(crate) use relocation::ExportTable;
pub(crate) use service::{
    EXPORT_CREATED, EXPORT_DELETED, EXPORT_DOWNLOADED, EXPORT_FINISHED, EXPORTS_MANAGE, RUN_EXPORT,
    RUN_FILTERED_EXPORT,
};
pub(crate) use wiring::{ExportSettings, Wiring};

/// A column of an exporter: its name (the header in the file) and the type of its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportColumn {
    name: &'static str,
    description: &'static str,
    kind: ColumnKind,
}

impl ExportColumn {
    /// Column `name` (lowercase letters, digits and `_`) of type `kind`, described in English. Give it the name of the
    /// importer's column when the file should import again.
    pub const fn new(name: &'static str, kind: ColumnKind, description: &'static str) -> Self {
        ExportColumn { name, description, kind }
    }

    /// A text column.
    pub const fn text(name: &'static str, description: &'static str) -> Self {
        Self::new(name, ColumnKind::Text, description)
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }

    pub const fn kind(&self) -> ColumnKind {
        self.kind
    }
}

/// An exporter a module declares in `Manifest::exporters`, key `<module>.<kind>` (e.g. `notes.notes`).
///
/// `permission` is the module's own read permission: a person needs it to start an export and to download the file, and
/// the handler limits the rows to what that person may see, the way the module's REST list does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exporter {
    key: &'static str,
    description: &'static str,
    permission: Permission,
    columns: &'static [ExportColumn],
    filters: &'static [ExportFilter],
}

impl Exporter {
    /// Exporter `key`, described in English for the person exporting, needing `permission`, writing `columns` in this
    /// order.
    pub const fn new(
        key: &'static str,
        description: &'static str,
        permission: Permission,
        columns: &'static [ExportColumn],
    ) -> Self {
        Exporter { key, description, permission, columns, filters: &[] }
    }

    /// Takes `filters`: a run may give a value for any of them, and one that is not here is refused.
    pub const fn filters(self, filters: &'static [ExportFilter]) -> Self {
        Exporter { filters, ..self }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }

    pub const fn permission(&self) -> Permission {
        self.permission
    }

    pub const fn columns(&self) -> &'static [ExportColumn] {
        self.columns
    }

    /// The filters it takes.
    pub const fn declared_filters(&self) -> &'static [ExportFilter] {
        self.filters
    }
}

impl Declared for Exporter {
    const NAME: &'static str = "exporter";
    const MANIFEST: &'static str = "exporters";

    fn key(&self) -> &'static str {
        self.key
    }

    fn problems(&self, module: &str) -> Vec<String> {
        let columns = self.columns.iter().map(|column| (column.name, column.description));
        let mut problems =
            problems_of(Self::NAME, module, self.key, self.description, self.permission, columns);
        problems.extend(filter::problems(self.key, self.filters));
        problems
    }
}

/// A declared exporter, with the module that declared it.
pub(crate) type CatalogExporter = Found<Exporter>;

/// Every declared exporter and the handlers the modules registered at start (`StartContext::export_handler`).
pub(crate) type ExportRegistry = Registry<Exporter, dyn ExportHandler>;
