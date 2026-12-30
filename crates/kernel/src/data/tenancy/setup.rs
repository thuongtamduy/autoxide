//! What the lifecycle of a tenant (erasing, exporting, backing up) needs from every module.

use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::Error;
use crate::migration::Migrator;
use crate::module::Slot;
use crate::transfer::CopiedTable;

/// Rows of the tenant in one table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantTableRows {
    #[schema(example = "notes_note")]
    pub table: String,
    pub rows: u64,
}

impl From<CopiedTable> for TenantTableRows {
    fn from(copied: CopiedTable) -> Self {
        TenantTableRows { table: copied.table, rows: copied.rows }
    }
}

/// What every module declares about the data of its tenants: filled once after every module has started
/// (`Modules::start_in`). Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct TenantSetup {
    declared: Arc<OnceLock<Setup>>,
    /// What modules do before a tenant is erased for good (`BeforeTenantErased`): enabled modules' contributions,
    /// then turned-off modules' (`DormantContext::before_tenant_erased`), in registration order.
    erase_hooks: Arc<Slot<Arc<EraseHooks>>>,
}

type EraseHooks = Vec<super::erasure::NamedEraseHook>;

pub(crate) struct Setup {
    pub(crate) modules: Vec<&'static str>,
    pub(crate) control_plane: Vec<&'static str>,
    /// Every migration of the program, with those of the turned-off modules applied everywhere: a scheduled backup
    /// copies exactly the migrations applied at its source, so their tables go along where they exist (dormant mode).
    pub(crate) backup_migrator: Migrator,
    /// Tables kept when a tenant is deleted for good (`Manifest::retained_tables`).
    pub(crate) retained: Vec<&'static str>,
    /// Purposes of the data keys kept when a tenant is deleted for good (`Manifest::retained_keys`).
    pub(crate) retained_keys: Vec<&'static str>,
    /// Columns left out of tenant data exports (`Manifest::secret_columns`).
    pub(crate) secret_columns: Vec<(&'static str, &'static str)>,
    /// Tables left out of tenant data exports (`Manifest::unexported_tables`).
    pub(crate) unexported_tables: Vec<&'static str>,
    /// Columns holding values sealed per tenant (`Manifest::sealed`).
    pub(crate) sealed: Vec<crate::secret::SealedColumn>,
    /// Tables whose organization unit decides access (`Manifest::access_scoped`).
    pub(crate) access_scoped: Vec<&'static str>,
    /// Modules present in the binary but turned off (`AUTOXIDE_MODULES`) with their own migrations (dormant
    /// mode): deleting and exporting a tenant cover their tables too. `control_plane`, `retained` and the other lists
    /// already include their declarations.
    pub(crate) dormant: Vec<&'static str>,
}

impl TenantSetup {
    pub(crate) fn fill(&self, setup: Setup, erase_hooks: EraseHooks) {
        let _ = self.declared.set(setup);
        self.erase_hooks.fill(Arc::new(erase_hooks));
    }

    /// Drops the hooks (with the module registry): no tenant is erased from then on, never without a module's clean-up.
    pub(crate) fn release(&self) {
        self.erase_hooks.release();
    }

    /// The migrator of scheduled backups (`Setup::backup_migrator`).
    pub(crate) fn backup_migrator(&self) -> Result<&Migrator, Error> {
        Ok(&self.get()?.backup_migrator)
    }

    /// Tables that every module declares kept when a tenant is deleted for good.
    pub(crate) fn retained(&self) -> Result<Vec<&'static str>, Error> {
        Ok(self.get()?.retained.clone())
    }

    /// Purposes of the data keys kept when a tenant is deleted for good.
    pub(crate) fn retained_keys(&self) -> Result<Vec<&'static str>, Error> {
        Ok(self.get()?.retained_keys.clone())
    }

    /// Columns every module declares secret (left out of tenant data exports).
    pub(crate) fn secret_columns(&self) -> Result<Vec<(&'static str, &'static str)>, Error> {
        Ok(self.get()?.secret_columns.clone())
    }

    /// Tables left out of tenant data exports.
    pub(crate) fn unexported_tables(&self) -> Result<Vec<&'static str>, Error> {
        Ok(self.get()?.unexported_tables.clone())
    }

    /// Columns holding values sealed per tenant.
    pub(crate) fn sealed(&self) -> Result<&[crate::secret::SealedColumn], Error> {
        Ok(&self.get()?.sealed)
    }

    /// Tables whose organization unit decides what someone may do.
    pub(crate) fn access_scoped(&self) -> Result<&[&'static str], Error> {
        Ok(&self.get()?.access_scoped)
    }

    /// The modules' hooks run before a tenant is erased for good.
    pub(crate) fn erase_hooks(&self) -> Result<Arc<EraseHooks>, Error> {
        self.erase_hooks.get()?.ok_or_else(not_started)
    }

    fn get(&self) -> Result<&Setup, Error> {
        self.declared.get().ok_or_else(not_started)
    }

    /// Every module's names, the turned-off modules too, and the control-plane tables: what deleting and exporting a
    /// tenant cover (dormant mode). A module whose tables do not exist in a database simply has no table there.
    pub(crate) fn tenant_tables(&self) -> Result<(Vec<&'static str>, Vec<&'static str>), Error> {
        let setup = self.get()?;
        let modules = setup.modules.iter().chain(&setup.dormant).copied().collect();
        Ok((modules, setup.control_plane.clone()))
    }
}

fn not_started() -> Error {
    Error::internal("the tenant setup is used before modules started")
}
