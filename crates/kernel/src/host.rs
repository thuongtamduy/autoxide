//! The internal tier of the kernel: parts only the `autoxide` binary drives, which the kernel itself also runs
//! (the scheduled backup, moving / splitting / exporting tenants, managing placements and their migrations), so their
//! code stays here. Reachable from outside
//! the kernel only with the cargo feature `host`, which only `autoxide-host` turns on; the binary reaches them through
//! `autoxide_host::{backup, config, http, module, transfer, migration, tenancy}`.
//!
//! Nothing here is a contract: it may change in any release, and modules must not use it (`cargo xtask check`, rule
//! `host-tier`). It is not covered by `cargo semver-checks`, which runs with the default features.

// Như `unstable.rs`: mô-đun gốc ở nhóm riêng (`data/`), ở đây chỉ mở đường. Trong kernel vẫn viết `crate::backup::…`.
pub use crate::data::{backup, transfer};

/// The binary's own configuration: where logs and traces go, and the generated `.env.example` / configuration manifest.
pub mod config {
    pub use crate::config::env_example::render_env_example;
    pub use crate::config::log::{LogConfig, LogFormat, LogLevel};
    pub use crate::config::manifest::render_config_manifest;
    pub use crate::config::trace::TraceConfig;
}

/// Choosing the modules of a process (`AUTOXIDE_MODULES`): the list of every module the binary knows and the
/// selection read from the configuration.
pub mod module {
    pub use crate::module::selection::{DormantModule, MODULES, Selection, SelectionError};
}

/// Serving the HTTP application: listening, the health endpoints, graceful shutdown. The binary builds the app with
/// `autoxide_kernel::unstable::http::build` and serves it with these.
pub mod http {
    pub use crate::http::health::{Draining, health_routes};
    pub use crate::http::server::{Shutdown, serve, serve_with_limit, shutdown_signal};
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
/// placements through [`DatabaseRegistry`] (`unstable::tenancy`).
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

    /// The own file storage of placement `id` (re-reads the table); `None`: the placement uses the shared storage.
    pub async fn placement_storage(
        registry: &DatabaseRegistry,
        id: PlacementId,
    ) -> Result<Option<Arc<dyn Storage>>, Error> {
        registry.placement_storage(id).await
    }
}
