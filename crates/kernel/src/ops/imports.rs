//! Bulk import: one shared way for every module to take rows from a CSV or Excel (`.xlsx`) file, e.g. a tenant
//! moving over from another system.
//!
//! - **Declared statically**: a module lists its importers in `Manifest::importers` ([`Importer`]: key
//!   `<module>.<kind>`, an English description, the permission the person importing needs, the columns with their
//!   type). The part that needs the module's service is registered at `start` with `StartContext::import_handler`: an
//!   [`ImportHandler`] checks one row (every error of the row, by column) and writes a batch of valid rows in a write
//!   transaction the kernel opens — through the same service functions REST calls.
//! - **A run** (`kernel_imports`, tenant level): created by `POST /api/v1/kernel/imports` (the raw file as the body)
//!   or the MCP tool `create_import`. The file is kept in the tenant's database in pieces (`kernel_import_chunks`), so
//!   no file store is needed, and deleted as soon as the run ends. A job (`kernel.run_import`) reads the file row by
//!   row (never the whole file in memory), checks each row and writes batches of 200 in short transactions (checking the person again before each); the
//!   progress (rows read / valid / failed / written) commits with each batch, so a job run again after a crash goes
//!   on after the last committed batch and never writes a row twice. `dry_run` checks without writing.
//! - **Errors** of each row (`kernel_import_errors`, at most `AUTOXIDE_IMPORT_MAX_ERRORS`) are listed as JSON or
//!   downloaded as CSV; a cell that a spreadsheet would read as a formula is defused.
//! - **Who sees a run**: the person who created it, and the tenant's import administrators (`kernel.imports.manage`).
//!   The runs of a person whose account is deleted go with it ([`personal`]).
//!   Creating, finishing and cancelling a run record events (`kernel.import_*`) the audit log keeps.

use crate::access::Permission;
use crate::ops::bulk::{Declared, Found, Registry, problems_of};

mod clean;
pub(crate) mod csv;
mod groups;
mod handler;
pub(crate) mod message;
mod personal;
mod rest;
pub(crate) mod rows;
mod run;
mod service;
mod source;
mod tools;
mod uploaded;
mod views;
mod wiring;

#[cfg(test)]
mod tests;

pub(crate) use clean::CLEAN_IMPORTS;
pub(crate) use handler::{Erased, erase};
pub use handler::{ImportBatch, ImportContext, ImportHandler, ImportRow};
pub(crate) use personal::WithImports;
pub(crate) use service::{
    IMPORT_CANCELLED, IMPORT_CREATED, IMPORT_FINISHED, IMPORTS_MANAGE, RUN_IMPORT,
};
#[cfg(feature = "unstable")]
pub use uploaded::UploadedFile;
pub use uploaded::UploadedFiles;
pub(crate) use wiring::{ImportSettings, Wiring};

/// The type of the values of a column; the kernel checks it before the importer sees the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColumnKind {
    /// Any text.
    Text,
    /// A whole number (`-12`, `3400`); amounts of money are whole numbers of the smallest unit.
    Integer,
    /// `true` / `false` (also `1` / `0`, `yes` / `no`), any letter case.
    Boolean,
    /// A date, `YYYY-MM-DD` (an Excel date cell is read as one).
    Date,
    /// A moment in time, RFC 3339 (`2026-12-10T08:30:00Z`).
    Timestamp,
    /// A UUID.
    Uuid,
}

impl ColumnKind {
    /// The name in the API (`text`, `integer`…).
    pub const fn as_str(self) -> &'static str {
        match self {
            ColumnKind::Text => "text",
            ColumnKind::Integer => "integer",
            ColumnKind::Boolean => "boolean",
            ColumnKind::Date => "date",
            ColumnKind::Timestamp => "timestamp",
            ColumnKind::Uuid => "uuid",
        }
    }
}

/// A column an importer reads: its name (the header in the file), its type, whether a value is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportColumn {
    name: &'static str,
    description: &'static str,
    kind: ColumnKind,
    required: bool,
    max_length: Option<u32>,
}

impl ImportColumn {
    /// Column `name` (lowercase letters, digits and `_`) of type `kind`, described in English; optional.
    pub const fn new(name: &'static str, kind: ColumnKind, description: &'static str) -> Self {
        ImportColumn { name, description, kind, required: false, max_length: None }
    }

    /// A text column.
    pub const fn text(name: &'static str, description: &'static str) -> Self {
        Self::new(name, ColumnKind::Text, description)
    }

    /// Every row must have a value.
    pub const fn required(self) -> Self {
        ImportColumn { required: true, ..self }
    }

    /// At most `characters` characters.
    pub const fn max_length(self, characters: u32) -> Self {
        ImportColumn { max_length: Some(characters), ..self }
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

    pub const fn is_required(&self) -> bool {
        self.required
    }

    pub const fn limit(&self) -> Option<u32> {
        self.max_length
    }
}

/// An importer a module declares in `Manifest::importers`, key `<module>.<kind>` (e.g. `notes.notes`).
///
/// `permission` is the module's own write permission: a person needs it to start an import, and the handler checks
/// it again on each row the way the module's REST endpoint does (for instance at the unit of the row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Importer {
    key: &'static str,
    description: &'static str,
    permission: Permission,
    columns: &'static [ImportColumn],
    group: Option<&'static str>,
}

impl Importer {
    /// Importer `key`, described in English for the person importing, needing `permission`, reading `columns`.
    pub const fn new(
        key: &'static str,
        description: &'static str,
        permission: Permission,
        columns: &'static [ImportColumn],
    ) -> Self {
        Importer { key, description, permission, columns, group: None }
    }

    /// Rows next to each other with the same value in the required column `column` belong together, e.g. the lines of one
    /// document: they are written in one transaction or not at all, and an error in one refuses them all. The file must
    /// keep the rows of a group together, at most 1000 of them; otherwise the run fails before it writes anything.
    pub const fn grouped_by(self, column: &'static str) -> Self {
        Importer { group: Some(column), ..self }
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

    pub const fn columns(&self) -> &'static [ImportColumn] {
        self.columns
    }

    /// The column whose value says which rows belong together ([`grouped_by`](Self::grouped_by)).
    pub const fn group_column(&self) -> Option<&'static str> {
        self.group
    }
}

impl Declared for Importer {
    const NAME: &'static str = "importer";
    const MANIFEST: &'static str = "importers";

    fn key(&self) -> &'static str {
        self.key
    }

    fn problems(&self, module: &str) -> Vec<String> {
        let columns = self.columns.iter().map(|column| (column.name, column.description));
        let mut problems =
            problems_of(Self::NAME, module, self.key, self.description, self.permission, columns);
        if let Some(group) = self.group
            && !self.columns.iter().any(|column| column.name == group && column.required)
        {
            problems.push(format!(
                "importer `{}` groups its rows by `{group}`, which is not a required column of it",
                self.key
            ));
        }
        problems
    }
}

/// A declared importer, with the module that declared it.
pub(crate) type CatalogImporter = Found<Importer>;

/// Every declared importer and the handlers the modules registered at start (`StartContext::import_handler`).
pub(crate) type ImportRegistry = Registry<Importer, dyn Erased>;
