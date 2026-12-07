//! Per-module migrations: each module declares its own migrations, has its own tracking table, and moves
//! up / down independently of other modules.
//!
//! - The `notes` module records its migration history in the table `notes_migrations`. A module owns its
//!   tables, this one included, so removing a module or splitting it into its own service does not touch
//!   other modules.
//! - Every migration runs in a transaction on BOTH databases: a failure midway leaves nothing behind. (The
//!   library default is to not use a transaction on SQLite; here it is forced so both databases behave alike.)
//! - A committed migration is never edited: add a new migration (`CLAUDE.md`).
//!
//! Modules write migrations as [`Migration`]s that record steps in a [`Plan`], with
//! `use autoxide_kernel::migration::prelude::*;`.
//!
//! **Data upgrades** ([`DataUpgrade`], `Manifest::upgrades`): data upgrade work that needs the program
//! configuration (e.g. re-encrypting old secrets with the `AUTOXIDE_SECRET_KEY` key). Named `u0001_…`,
//! recorded in the same `<m>_migrations` table, run by `migrate up` right after the schema migration declared
//! in [`DataUpgrade::after`]; while an upgrade is pending, `serve` refuses to run, as with a pending
//! migration. An upgrade runs OUTSIDE the migration transaction (it opens its own transaction) and must be
//! re-runnable from the start: after a failure midway, the next run continues with the unfinished part.

use std::fmt;
use std::sync::Arc;

use crate::database::Database;
use crate::error::Error;
use crate::secret::SecretKey;

mod helpers;
// Chạy migration của mọi module và lỗi của nó: hạng thử nghiệm, mở ra ngoài ở `crate::unstable::migration`.
pub(crate) mod migrator;
// Hạng nội bộ: mở ra ngoài ở `crate::host::migration`.
mod history;
#[cfg_attr(not(feature = "host"), allow(dead_code))]
pub(crate) mod lock;
// Rollback và câu báo "chưa migrate" của lệnh CLI chỉ binary dùng: hạng nội bộ, chỉ có khi bật feature `host`
// (đường `autoxide_kernel::host::migration`, binary dùng qua `autoxide_host::migration`).
#[cfg(feature = "host")]
pub(crate) mod pending;
mod plan;
#[cfg(feature = "host")]
pub(crate) mod rollback;
pub mod schema;
pub use helpers::{HelperTable, helper_tables};
pub(crate) use history::installed as module_installed;
pub(crate) use lock::MigrationLock;
use migrator::{Entry, failure};
pub(crate) use migrator::{MigrationError, MigrationState, Migrator};
pub use plan::{Alter, DataStep, ForeignKey, ForeignKeyAction, Index, Migration, Plan, Table};

/// A data upgrade of a module. See the top of the file.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait DataUpgrade: Send + Sync {
    /// Name, unique within the module, of the form `u0001_<task>`.
    fn name(&self) -> &'static str;

    /// Schema migration of the same module that the upgrade runs right after.
    fn after(&self) -> &'static str;

    /// Upgrades the data. Re-runnable (skips rows already upgraded).
    async fn up(&self, context: &UpgradeContext) -> Result<(), Error>;

    /// Restores the data to its previous form (so an older program version can read it). Re-runnable.
    async fn down(&self, context: &UpgradeContext) -> Result<(), Error>;
}

/// What a data upgrade needs: the database and the program key.
#[derive(Clone, Debug)]
pub struct UpgradeContext {
    database: Database,
    secret: SecretKey,
    // Module của upgrade đang chạy (nhãn của số đo `kernel_all_tenant_queries`); `Migrator` đặt trước mỗi upgrade.
    module: &'static str,
}

impl UpgradeContext {
    /// Context on `database` with the key `secret`; for module tests. The program builds it inside
    /// `Migrator`.
    pub fn new(database: Database, secret: SecretKey) -> Self {
        UpgradeContext { database, secret, module: "" }
    }

    /// The same context for an upgrade of `module`.
    pub(crate) fn of_module(&self, module: &'static str) -> Self {
        UpgradeContext { module, ..self.clone() }
    }

    /// Handles of `db` that read and write tenant records of **every** tenant on the database being upgraded,
    /// without the tenant filter: a data upgrade rewrites the rows of all tenants (it runs once per database).
    /// `reason` says why, in a few words; each use is counted in `kernel_all_tenant_queries{module}` like
    /// [`ControlPlane::all_tenants`](crate::db::ControlPlane::all_tenants). Only data upgrades the `Migrator` runs get
    /// one, labelled with their module.
    pub fn all_tenants(&self, reason: &'static str) -> crate::db::AllTenants<'_> {
        crate::db::AllTenants::counted(&self.database, self.module, reason)
    }

    pub fn database(&self) -> &Database {
        &self.database
    }

    /// The program key (`SecretKey::sealer` to encrypt secrets).
    pub fn secret(&self) -> &SecretKey {
        &self.secret
    }

    /// Data keys wrapped with the installation key (kinds `chain`, `sign`) on the database being upgraded:
    /// built from the program key; tenant keys are not available here (no key store).
    #[cfg(feature = "unstable")]
    pub fn data_keys(&self) -> crate::security::keys::DataKeysOn {
        crate::security::keys::DataKeys::new(self.secret.clone(), None).on(&self.database)
    }
}

/// Everything needed to write a migration: the [`Migration`] trait, the [`Plan`] steps and the column builders
/// of [`schema`].
//
// Chỉ kiểu của kernel: migration của module không thấy thư viện dựng câu lệnh (sea-query) bên dưới.
pub mod prelude {
    pub use super::schema;
    pub use super::{Alter, DataStep, ForeignKey, ForeignKeyAction, Index, Migration, Plan, Table};
}

/// The migrations of one module, in the order they are applied.
#[derive(Clone)]
pub struct ModuleMigrations {
    module: &'static str,
    // `Arc` (con trỏ đếm tham chiếu): `ModuleMigrations` sao chép được (`Clone`) mà `Box<dyn Migration>` thì không.
    // Với `Arc`, "sao chép" chỉ là thêm một tham chiếu tới cùng migration.
    migrations: Vec<Arc<dyn Migration>>,
    upgrades: Vec<Arc<dyn DataUpgrade>>,
    /// Applied only to a database where the module is installed — its history table records at least one
    /// migration (a turned-off module, dormant mode): its tables stay up to date where it ran, and a new
    /// database never gets them.
    where_installed: bool,
}

impl ModuleMigrations {
    /// `module` is the module name (lowercase, digits, `_`; starts with a letter). Every table of the
    /// module must carry the prefix `<module>_`.
    pub fn new(module: &'static str, migrations: Vec<Box<dyn Migration>>) -> Self {
        ModuleMigrations {
            module,
            migrations: migrations.into_iter().map(Arc::from).collect(),
            upgrades: Vec::new(),
            where_installed: false,
        }
    }

    /// Applies these migrations only to a database where the module is installed: its history table records
    /// at least one migration (the module ran there and was not migrated all the way down); elsewhere the
    /// module counts as having nothing pending. Used for modules that are in the program but turned off
    /// (dormant mode).
    #[must_use]
    pub fn where_installed(mut self) -> Self {
        self.where_installed = true;
        self
    }

    /// The module has nothing to do on `connection`: it is applied only where installed, and is not.
    async fn skipped_on<C: sea_orm::ConnectionTrait>(
        &self,
        connection: &C,
    ) -> Result<bool, MigrationError> {
        if !self.where_installed {
            return Ok(false);
        }
        let installed = history::installed(connection, &self.history_table())
            .await
            .map_err(|error| failure(self.module, "cannot read migration status", &error))?;
        Ok(!installed)
    }

    /// Adds the data upgrades of the module.
    pub fn with_upgrades(mut self, upgrades: Vec<Box<dyn DataUpgrade>>) -> Self {
        self.upgrades = upgrades.into_iter().map(Arc::from).collect();
        self
    }

    /// Schema migrations and upgrades in run order: each upgrade right after the migration it declares.
    fn entries(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        for migration in &self.migrations {
            entries.push(Entry::Schema(Arc::clone(migration)));
            for upgrade in
                self.upgrades.iter().filter(|upgrade| upgrade.after() == migration.name())
            {
                entries.push(Entry::Upgrade(Arc::clone(upgrade)));
            }
        }
        entries
    }

    pub fn module(&self) -> &'static str {
        self.module
    }

    /// Name of the table that records the migration history of the module.
    pub fn history_table(&self) -> String {
        format!("{}_migrations", self.module)
    }

    fn names(&self) -> Vec<String> {
        self.migrations
            .iter()
            .map(|migration| migration.name().to_owned())
            .chain(self.upgrades.iter().map(|upgrade| upgrade.name().to_owned()))
            .collect()
    }
}

impl fmt::Debug for ModuleMigrations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleMigrations")
            .field("module", &self.module)
            .field("migrations", &self.names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Named(&'static str);

    impl Migration for Named {
        fn name(&self) -> &'static str {
            self.0
        }

        fn up(&self, _plan: &mut Plan) {}

        fn down(&self, _plan: &mut Plan) {}
    }

    fn one() -> Vec<Box<dyn Migration>> {
        vec![Box::new(Named("m0001_first"))]
    }

    fn duplicated() -> Vec<Box<dyn Migration>> {
        vec![Box::new(Named("m0001_first")), Box::new(Named("m0001_first"))]
    }

    fn badly_named() -> Vec<Box<dyn Migration>> {
        vec![Box::new(Named("Create Users"))]
    }

    fn error(modules: Vec<ModuleMigrations>) -> String {
        Migrator::new(modules).unwrap_err().to_string()
    }

    #[test]
    fn khai_bao_hop_le_duoc_nhan() {
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("auth", one()),
            ModuleMigrations::new("notes", one()),
        ]);
        assert!(migrator.is_ok());
        assert!(Migrator::new(Vec::new()).is_ok());
        assert_eq!(ModuleMigrations::new("auth", one()).history_table(), "auth_migrations");
    }

    #[test]
    fn ten_migration_theo_thu_tu_chay() {
        let migrator = Migrator::new(vec![
            ModuleMigrations::new("auth", one()),
            ModuleMigrations::new(
                "notes",
                vec![Box::new(Named("m0001_a")), Box::new(Named("m0002_b"))],
            ),
        ])
        .unwrap();
        assert_eq!(migrator.names(), ["auth/m0001_first", "notes/m0001_a", "notes/m0002_b"]);
    }

    #[test]
    fn ten_module_sai_dang_bi_tu_choi() {
        for module in ["", "Auth", "1auth", "auth-keys", "auth_", "au th"] {
            let message = error(vec![ModuleMigrations::new(module, one())]);
            assert!(
                message.contains("must be lowercase letters, digits and `_`"),
                "{module}: {message}"
            );
        }
    }

    #[test]
    fn module_dang_ky_hai_lan_bi_tu_choi() {
        let message =
            error(vec![ModuleMigrations::new("auth", one()), ModuleMigrations::new("auth", one())]);
        assert!(message.contains("module `auth` is registered twice"), "{message}");
    }

    #[test]
    fn migration_trung_ten_hoac_sai_dang_bi_tu_choi() {
        let message = error(vec![ModuleMigrations::new("auth", duplicated())]);
        assert!(message.contains("module `auth`: migration `m0001_first` is declared twice"));

        let message = error(vec![ModuleMigrations::new("auth", badly_named())]);
        assert!(message.contains("migration name `Create Users` must be lowercase"), "{message}");
    }

    #[test]
    fn ten_module_la_tien_to_cua_module_khac_bi_tu_choi() {
        let message = error(vec![
            ModuleMigrations::new("auth", one()),
            ModuleMigrations::new("auth_keys", one()),
        ]);
        assert!(message.contains("module names `auth` and `auth_keys` are ambiguous"), "{message}");
        // `auth` và `authz` không đụng nhau: tiền tố bảng là `auth_` và `authz_`.
        assert!(
            Migrator::new(vec![
                ModuleMigrations::new("auth", one()),
                ModuleMigrations::new("authz", one())
            ])
            .is_ok()
        );
    }

    #[test]
    fn moi_loi_khai_bao_duoc_bao_cung_luc() {
        let message = error(vec![
            ModuleMigrations::new("Auth", one()),
            ModuleMigrations::new("notes", duplicated()),
        ]);
        assert!(message.contains("`Auth`") && message.contains("declared twice"), "{message}");
    }
}
