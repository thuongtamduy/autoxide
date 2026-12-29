//! The internal tier of the kernel: parts only the `autoxide` binary drives, which the kernel itself also runs
//! (the scheduled backup, exporting and erasing tenants, managing placements and their migrations), so their
//! code stays here. Reachable from outside
//! the kernel only with the cargo feature `host`, which only `autoxide-host` turns on; the binary reaches them through
//! `autoxide_host::{backup, config, http, module, transfer, migration, tenancy}`.
//!
//! Some items of other paths are public only with this feature too (`#[unstable_pub(feature = "host")]`): opening a
//! database and its raw connections (`database::Database::connect`, `read`, `write`, `begin_write`, `begin_snapshot`,
//! `database::statement`) and reading the database configuration (`unstable::config::DatabaseConfig::read`,
//! `DatabaseUrl::expose`, `ConfigSource::load` / `get`, `Config::read`).
//!
//! Nothing here is a contract: it may change in any release, and modules must not use it (`cargo xtask check`, rule
//! `host-tier`). It is not covered by `cargo semver-checks`, which runs with the default features.

// Như `unstable.rs`: mô-đun gốc ở nhóm riêng (`data/`), ở đây chỉ mở đường. Trong kernel vẫn viết `crate::backup::…`.
pub use crate::data::{backup, transfer};

/// Naming the running program (see [`crate::program`]).
pub mod program {
    /// Names the running program, once, when it starts; later calls change nothing. Returns whether this call set
    /// it.
    pub fn set_name(name: &'static str) -> bool {
        crate::program::set_name(name)
    }
}

/// Opening a database: its error, and what only the binary and the test kit ask of it (whether a SQLite file is still
/// empty, counting the statements a piece of work runs).
pub mod database {
    pub use crate::data::database::connect::sqlite_file_has_no_tables;
    pub use crate::data::database::error::DatabaseError;
    pub use crate::data::database::observe::{in_statement_scope, statement_scope};
}

/// Trace export settings the binary applies: whether a caller's `traceparent` becomes the parent of the request span.
pub mod telemetry {
    pub use crate::ops::telemetry::trust_caller_trace;
}

/// The binary's own configuration: where logs and traces go, and the generated `.env.example` / configuration manifest.
pub mod config {
    pub use crate::config::env_example::render_env_example;
    pub use crate::config::log::{LogConfig, LogFilter, LogFormat, LogLevel};
    pub use crate::config::manifest::render_config_manifest;
    pub use crate::config::trace::{TraceConfig, TraceSampler};
}

/// Choosing the modules of a process (`AUTOXIDE_MODULES`): the list of every module the binary knows and the
/// selection read from the configuration.
pub mod module {
    pub use crate::module::selection::{DormantModule, MODULES, Selection, SelectionError};
}

/// Serving the HTTP application: listening, the health endpoints, graceful shutdown. The binary builds the app with
/// `autoxide_kernel::unstable::http::build` and serves it with these.
pub mod http {
    #[cfg(feature = "testing")]
    pub use crate::http::health::observe_replica;
    pub use crate::http::health::{Draining, health_routes, watch_read_replica};
    pub use crate::http::server::{Shutdown, serve, serve_with_config, shutdown_signal};
}

/// Running migrations from the command line: the migration lock, rolling a database back to an earlier release, the
/// "migrations pending" error of the CLI commands.
pub mod migration {
    pub use crate::data::migration::lock::MigrationLock;
    pub use crate::data::migration::pending::pending_error;
    pub use crate::data::migration::rollback::{
        DryRunLimits, LostData, RollbackPlan, RollbackStep, rollback, rollback_plan,
    };
}

/// Operating the databases of a multi-tenant installation: building the registry from the configuration, adding
/// placements and running their migrations and upgrades, closing the placement pools. Modules reach tenants and
/// placements through `DatabaseRegistry` (`unstable::tenancy`).
pub mod tenancy {
    use std::sync::Arc;

    use crate::data::tenancy::{DatabaseRegistry, PlacementId};
    use crate::error::Error;
    use crate::migration::MigrationError;
    use crate::module::Modules;
    use crate::storage::Storage;

    pub use crate::data::tenancy::migration_runs::PlacementMigrationQueue;
    pub use crate::data::tenancy::placements::{
        EarlierUpgrade, MigrationReport, NewPlacement, PlacementCheck, PlacementFailure,
        PlacementMigrations, Placements, SchemaState, UpgradeRun,
    };
    pub use crate::data::tenancy::registry::{
        RegistryWatch, close_placements, open_databases, registry, watch,
    };

    /// Manages the placements of `registry` with the migrations of every module of `modules` (the `autoxide
    /// placement` command, `migrate --all`, the periodic check of `serve`): puts the program's root key into the
    /// registry (to open encrypted placement URLs).
    pub fn placements(
        modules: &Modules,
        registry: &DatabaseRegistry,
    ) -> Result<Placements, MigrationError> {
        modules.placements(registry)
    }

    /// Every tenant of `registry` that still has data (single-tenant mode: the default tenant), for a command of the
    /// binary that walks every tenant (`autoxide keys`). A tenant that cannot be opened is skipped, with a log entry.
    /// Modules use `TenantDirectory::every_tenant` with a declared reason.
    pub async fn all_tenants(
        registry: &DatabaseRegistry,
    ) -> Result<Vec<crate::tenancy::TenantContext>, Error> {
        registry.all_tenants().await
    }

    /// The own file storage of placement `id` (re-reads the table); `None`: the placement uses the shared storage.
    pub async fn placement_storage(
        registry: &DatabaseRegistry,
        id: PlacementId,
    ) -> Result<Option<Arc<dyn Storage>>, Error> {
        registry.placement_storage(id).await
    }
}

/// What `autoxide secrets reseal` works on.
pub mod secret {
    pub use crate::security::secret::reseal::SealedColumn;
}

/// Claiming jobs from the queue by hand and the default attempt limit (the worker does both itself).
pub mod job {
    pub use crate::job::claim::{Claim, ClaimRequest, claim_for};
    pub use crate::job::worker::DEFAULT_MAX_ATTEMPTS;
}

/// For the test kit only (feature `testing`, which `autoxide-testkit` turns on; never in an application): handles
/// that skip the tenant filter and the registration of tables without building modules. Tests reach them through
/// `autoxide_testkit`.
#[cfg(feature = "testing")]
pub mod testing {
    use crate::database::Database;
    use crate::db::{AllTenants, ControlPlane};

    /// Handles across every tenant of `database`, to look at tables directly.
    pub fn all_tenants(database: &Database) -> AllTenants<'_> {
        AllTenants { database }
    }

    /// The door to other tenants module `manifest` gets at start (`context.kernel::<TenantDirectory>()`), over
    /// `registry` and the plans of `entitlements`, for a test that builds a service by hand: it accepts only the
    /// cross-tenant reasons the manifest declares, as in production.
    pub fn tenant_directory(
        registry: crate::tenancy::DatabaseRegistry,
        manifest: &crate::module::Manifest,
        entitlements: crate::entitlement::EntitlementsHandle,
    ) -> crate::tenancy::TenantDirectory {
        crate::tenancy::TenantDirectory::declared_by(registry, manifest, entitlements)
    }

    /// The control-plane handle module `module` gets at start, for a test that builds a service by hand.
    pub fn control_plane(database: &Database, module: &'static str) -> ControlPlane {
        ControlPlane::new(database.clone(), module)
    }

    /// Registers tenant tables without building modules.
    pub fn register_tenant_tables(tables: &[&'static str]) {
        crate::db::register_tenant_tables(tables.iter().copied());
    }

    /// Registers control-plane tables without building modules (a test table of a global record).
    pub fn register_control_plane(tables: &[&'static str]) {
        crate::db::register_control_plane(tables.iter().copied());
    }

    /// From now on the reads of `database` (`read()`, every read handle) go to the database at `url` — a still copy
    /// the test kit made — while writes, `read_latest()` and the kernel's reads of the latest commit stay on the main
    /// database: a read replica that stopped replicating. Applies to every clone of `database`. Once per database.
    pub async fn serve_reads_from(
        database: &Database,
        url: &str,
    ) -> Result<(), crate::database::DatabaseError> {
        database.serve_reads_from(url).await
    }

    /// From now on the read replica of `database` does not answer (`Database::ping_read_replica` fails, reads on
    /// `read()` fail), while the main database works: a replica that died. Applies to every clone. Once per database.
    pub async fn break_read_replica(
        database: &Database,
    ) -> Result<(), crate::database::DatabaseError> {
        database.break_read_replica().await
    }
}
