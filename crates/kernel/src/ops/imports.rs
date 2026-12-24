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
//!   Creating, finishing and cancelling a run record events (`kernel.import_*`) the audit log keeps.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use crate::access::Permission;
use crate::error::Error;

mod clean;
mod csv;
mod handler;
mod message;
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
}

impl Importer {
    /// Importer `key`, described in English for the person importing, needing `permission`, reading `columns`.
    pub const fn new(
        key: &'static str,
        description: &'static str,
        permission: Permission,
        columns: &'static [ImportColumn],
    ) -> Self {
        Importer { key, description, permission, columns }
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

    /// The declaration problems of this importer of module `module`.
    fn problems(&self, module: &str) -> Vec<String> {
        let mut problems: Vec<String> =
            crate::entitlement::key_problem(module, self.key, "importer").into_iter().collect();
        let key = self.key;
        if self.description.trim().is_empty() {
            problems.push(format!("importer `{key}` has no description"));
        }
        if !self.permission.name().starts_with(&format!("{module}.")) {
            problems.push(format!(
                "importer `{key}` needs permission `{}`, which is not of module `{module}`: an importer writes \
                 into its own module",
                self.permission.name()
            ));
        }
        if self.columns.is_empty() {
            problems.push(format!("importer `{key}` declares no column"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for column in self.columns {
            if !crate::module::is_identifier(column.name) {
                problems.push(format!(
                    "importer `{key}` has column `{}`: use lowercase letters, digits and `_`",
                    column.name
                ));
            }
            if column.description.trim().is_empty() {
                problems.push(format!(
                    "importer `{key}` has column `{}` without a description",
                    column.name
                ));
            }
            if !seen.insert(column.name) {
                problems.push(format!("importer `{key}` declares column `{}` twice", column.name));
            }
        }
        problems
    }
}

/// A declared importer, with the module that declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CatalogImporter {
    pub module: &'static str,
    pub importer: Importer,
}

/// A declared importer and the handler its module registered.
pub(crate) type Ready = (CatalogImporter, Arc<dyn Erased>);

/// Every declared importer and the handlers the modules registered at start. Cheap to clone.
///
/// Built with the registry of modules; each module adds its handlers at its start (`StartContext::import_handler`),
/// the kernel's import service reads them. Dropping the registry of modules releases the handlers (they hold the
/// modules' services): a run asked after that fails with `shutting_down`.
#[derive(Clone, Default)]
pub(crate) struct ImportRegistry {
    inner: Arc<Slots>,
}

#[derive(Default)]
struct Slots {
    catalog: OnceLock<BTreeMap<&'static str, CatalogImporter>>,
    // `RwLock` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    handlers: RwLock<BTreeMap<&'static str, Arc<dyn Erased>>>,
    released: AtomicBool,
}

impl std::fmt::Debug for ImportRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportRegistry").finish_non_exhaustive()
    }
}

impl ImportRegistry {
    /// The registry of the importers the modules declare, with the declaration errors (a key without the module's
    /// prefix, a key declared twice, a column without a name…).
    pub(crate) fn build(declared: Vec<(&'static str, Vec<Importer>)>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut catalog = BTreeMap::new();
        for (module, importers) in declared {
            for importer in importers {
                problems.extend(importer.problems(module));
                if catalog.insert(importer.key, CatalogImporter { module, importer }).is_some() {
                    problems.push(format!("importer `{}` is declared twice", importer.key));
                }
            }
        }
        let registry = ImportRegistry::default();
        let _ = registry.inner.catalog.set(catalog);
        (registry, problems)
    }

    /// Every declared importer whose module registered its handler, by key.
    pub(crate) fn ready(&self) -> Vec<CatalogImporter> {
        let handlers = self.inner.handlers.read().unwrap_or_else(PoisonError::into_inner);
        self.inner
            .catalog
            .get()
            .into_iter()
            .flat_map(|catalog| catalog.values())
            .filter(|found| handlers.contains_key(found.importer.key))
            .copied()
            .collect()
    }

    /// The declared importer `key` and its handler; `None` when no started module serves it.
    pub(crate) fn get(&self, key: &str) -> Result<Option<Ready>, Error> {
        if self.inner.released.load(Ordering::SeqCst) {
            return Err(crate::module::stopped());
        }
        let Some(found) = self.inner.catalog.get().and_then(|catalog| catalog.get(key)).copied()
        else {
            return Ok(None);
        };
        let handlers = self.inner.handlers.read().unwrap_or_else(PoisonError::into_inner);
        Ok(handlers.get(key).map(|handler| (found, handler.clone())))
    }

    /// Registers the handler of `importer` for module `module` (at its start).
    pub(crate) fn register(
        &self,
        module: &'static str,
        importer: &Importer,
        handler: Arc<dyn Erased>,
    ) -> Result<(), Error> {
        let declared = self.inner.catalog.get().and_then(|catalog| catalog.get(importer.key));
        if declared.is_none_or(|found| found.module != module || found.importer != *importer) {
            return Err(Error::internal(format!(
                "module `{module}` registers a handler for importer `{}` it does not declare: list it in the \
                 module's `Manifest::importers`",
                importer.key
            )));
        }
        let mut handlers = self.inner.handlers.write().unwrap_or_else(PoisonError::into_inner);
        if handlers.insert(importer.key, handler).is_some() {
            return Err(Error::internal(format!(
                "module `{module}` registers a handler for importer `{}` twice",
                importer.key
            )));
        }
        Ok(())
    }

    /// Drops the handlers (with the registry of modules), so the modules' services they hold are freed.
    pub(crate) fn release(&self) {
        self.inner.released.store(true, Ordering::SeqCst);
        self.inner.handlers.write().unwrap_or_else(PoisonError::into_inner).clear();
    }
}
