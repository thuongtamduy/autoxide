//! Moving a tenant between placements, `shared` ↔ `dedicated`:
//! the command `autoxide tenant move` (runs directly on the server) and REST / MCP for platform staff only
//! (dry run by default; a real run is done by a background job).
//!
//! A move is one `kernel_tenant_moves` row (control plane) that goes through these states:
//!
//! 1. Start: in ONE transaction on the control database, the tenant goes `active` → `moving` (every request
//!    to the tenant gets `503 tenant_maintenance`) and the move is recorded as `copying`.
//! 2. `copying` → `copied`: waits for other servers to see `moving` (tenant cache TTL) and for running
//!    requests to finish (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`); waits for the tenant's jobs / events
//!    being run at the source to release their hold (`claimed_until`): workers and the dispatcher take no
//!    new work of a `moving` tenant; both databases must be fully migrated and different; copies every
//!    `tenant_id = X` row of every tenant-level table (including outbox and job queue: undelivered events
//!    and unrun jobs follow the data) in ONE transaction at the target, with the event
//!    `kernel.tenant_moved`; compares the row count of each table.
//! 3. `copied` → `switched`: recompares the row counts, then in one transaction on the control database
//!    changes the tenant's `placement_id` to the target and sets it back to `active`: the tenant is served
//!    from the new database immediately.
//! 4. `switched` → `done`: deletes the tenant's rows at the source (`keep_source`: deletes only the job
//!    queue and outbox so nothing runs twice; the remaining data is a backup copy, deleted later with
//!    [`TenantMoves::purge`]).
//!
//! - **Safe to rerun**: each step holds a lease (`runner`, `runner_until`, extended while running); two
//!   parties never run the same move. If the process dies midway: the tenant stays `moving` (or is already
//!   `active` at the target if past step 3); moving again to the same placement continues from the recorded
//!   state (step 2 deletes the tenant's rows at the target and copies again). Can be aborted before step 3
//!   ([`TenantMoves::abort`]).
//! - There are never two "live" copies: `placement_id` changes only after the row counts match, and the
//!   source is deleted only after the change.
//! - Not copied: control-plane tables (`kernel_tenants`, `kernel_placements`, domains...).
//! - Stored files (keys `tenants/<id>/…`): if two placements share a store (the same shared store, or own
//!   stores that point to the same place) nothing is copied. With different stores: step 2 copies every
//!   file of the tenant to the target's store (deleting the tenant's extra files there first, comparing
//!   file counts afterwards), step 4 deletes the files at the source (except `keep_source`; `purge` deletes
//!   them later). Before copying or deleting, a marker file is written at the target and looked for at the
//!   source: two different configurations that are actually the same place (e.g. an own store pointing at
//!   the very directory of the shared store) count as the same store, so a file in use is never deleted.

mod claims;
mod http;

use crate::time::Timestamp;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, Set,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use utoipa::ToSchema;
use uuid::Uuid;

use super::admin::{PlacementRow, TenantRow, hold_placement, plane};
use super::{
    DEFAULT_TENANT, DatabaseRegistry, MAIN_PLACEMENT, PlacementId, TenantContext, TenantId,
    TenantStatus, errors,
};
use crate::access::{Permission, Risk};
use crate::database::Database;
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::i18n::{Language, Translations};
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use crate::migration::Migrator;
use crate::storage::Storage;
use crate::transfer::{CopiedTable, TableKind, TenantTables, TransferError, same_database};

pub(super) use claims::{CLAIM_WAIT, wait_claims};
pub(super) use fence::Fence;
pub(crate) use finish::copy_gone;
pub(crate) use http::{routes, tools};
pub(super) use renewal::{
    Holder, Paced, commit_held, free_for, is_job, job_runner, left_to_another, renewing,
};

mod fence;
mod files;
mod finish;
mod phases;
mod preflight;
mod renewal;
mod steps;

/// Moves a tenant's data to another placement.
pub const TENANTS_MOVE: Permission = Permission::new(
    "kernel.tenants.move",
    "Move a tenant's data to another placement (database); the tenant is unavailable during the \
     move (platform staff only).",
)
.with_risk(Risk::Destructive);

pub(crate) const TENANT_MOVED: EventInfo =
    EventInfo::of::<TenantMoved>("The tenant's data was moved to another placement (database).");

/// Kind of job that runs a move started through REST / MCP.
pub(crate) const MOVE_TENANT: &str = "kernel.move_tenant";

const COPYING: &str = "copying";
const COPIED: &str = "copied";
const SWITCHED: &str = "switched";
const DONE: &str = "done";
const ABORTED: &str = "aborted";
/// States of a move not yet finished (the tenant may have data on two placements).
pub(crate) const UNFINISHED: [&str; 3] = [COPYING, COPIED, SWITCHED];

/// A party holds a move for at most this long without extending; while running it extends every third of that.
const LEASE: Duration = Duration::from_secs(120);

/// How long one try of the job `kernel.move_tenant` may run: copying is one transaction, and one cut off starts again
/// from nothing.
pub(crate) const JOB_LIMIT: Duration = Duration::from_hours(24);
/// The `kernel` outbox table: gets the extra event `kernel.tenant_moved` at the target.
const KERNEL_EVENTS: &str = "kernel_events";

mod entity {
    //! The `kernel_tenant_moves` table (control plane).
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_tenant_moves")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub from_placement_id: Uuid,
        pub to_placement_id: Uuid,
        pub keep_source: bool,
        pub state: String,
        /// JSON `[{"table": …, "rows": …}]`: the rows copied per table.
        pub tables: String,
        pub error: Option<String>,
        pub runner: Option<String>,
        pub runner_until: Option<Timestamp>,
        /// When the tenant became `moving`: other servers' caches wait from here.
        pub moving_since: Timestamp,
        pub requested_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        pub finished_at: Option<Timestamp>,
        /// The background job ran out of retries; cleared when the move is started again.
        pub gave_up: bool,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

use entity::{Column, Entity, Model};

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

/// Why the move cannot run now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantMoveBlocker {
    /// Stable code, the same as the error a real run would answer.
    #[schema(example = "tenant_move_schema_differs")]
    pub code: String,
    pub message: String,
}

/// What a move would do (dry run). Nothing is changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantMovePlan {
    pub tenant_id: Uuid,
    /// Slug of the tenant.
    #[schema(example = "acme")]
    pub tenant: String,
    /// Placement that keeps the tenant's data now.
    #[schema(example = "main")]
    pub from: String,
    /// Placement the data would move to.
    #[schema(example = "acme-db")]
    pub to: String,
    pub keep_source: bool,
    /// `true` when nothing blocks the move (`blocking` is empty).
    pub ready: bool,
    /// What must be fixed first; empty when the move can run.
    pub blocking: Vec<TenantMoveBlocker>,
    /// An interrupted move to `to` that a real run resumes.
    pub resumes: Option<Uuid>,
    /// Rows of the tenant that would be copied, per table, in copy order.
    pub tables: Vec<TenantTableRows>,
    /// Sum of `tables[].rows`.
    pub rows: u64,
    /// Files of the tenant that would be copied to the file storage of `to`. `0` in two cases:
    /// both placements keep files in the same storage (nothing to copy), or the tenant has no
    /// files.
    pub files: u64,
    /// Seconds the tenant answers `503 tenant_maintenance` before copying starts (other servers
    /// see the move and requests in progress finish); copying takes longer for many rows.
    pub settle_seconds: u64,
}

/// A move of a tenant to another placement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantMove {
    pub id: Uuid,
    pub tenant_id: Uuid,
    #[schema(example = "main")]
    pub from: String,
    #[schema(example = "acme-db")]
    pub to: String,
    /// The tenant's data is kept at `from` after the move; becomes `false` once that copy is
    /// deleted (`purge`, or a later move away from `from`).
    pub keep_source: bool,
    /// `copying` (the tenant answers `503`), `copied`, `switched` (the tenant works from `to`;
    /// the old placement is being cleaned), `done` or `aborted`.
    #[schema(example = "done")]
    pub state: String,
    /// Rows copied per table (after `copied`).
    pub tables: Vec<TenantTableRows>,
    /// Sum of `tables[].rows`.
    pub rows: u64,
    /// Why the last run stopped, when it did; running the move again resumes it.
    pub error: Option<String>,
    /// `true`: the background job gave up after its last retry (see `error`). The move stays in
    /// `state` (the tenant may still answer `503`) until it is started again (which resumes it)
    /// or aborted.
    pub gave_up: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// Payload of `kernel.tenant_moved`: the placements (`from`, `to`) and how many rows moved.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct TenantMoved {
    tenant_id: Uuid,
    from: String,
    to: String,
    rows: u64,
}

impl Event for TenantMoved {
    const NAME: &'static str = "kernel.tenant_moved";
}

/// Job that runs move `move_id` to completion.
#[derive(Debug, Serialize, Deserialize)]
struct MoveTenant {
    move_id: Uuid,
}

impl Job for MoveTenant {
    const KIND: &'static str = MOVE_TENANT;
}

/// What a move needs from every module: the module name (table owner), control-plane tables, migrations. Filled
/// once after every module has started (`Modules::start_in`). Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct MoveSetup(Arc<OnceLock<Setup>>);

pub(crate) struct Setup {
    pub(crate) modules: Vec<&'static str>,
    pub(crate) control_plane: Vec<&'static str>,
    pub(crate) migrator: Migrator,
    /// Like `migrator`, with the migrations of the turned-off modules applied everywhere: a scheduled backup copies
    /// exactly the migrations applied at its source, so their tables go along where they exist (dormant mode).
    pub(crate) backup_migrator: Migrator,
    /// Placement management (migrating a placement through the API).
    pub(crate) placements: super::Placements,
    /// Tables kept when a tenant is deleted for good (`Manifest::retained_tables`).
    pub(crate) retained: Vec<&'static str>,
    /// Purposes of the data keys kept when a tenant is deleted for good (`Manifest::retained_keys`).
    pub(crate) retained_keys: Vec<&'static str>,
    /// Columns left out of tenant data exports (`Manifest::secret_columns`).
    pub(crate) secret_columns: Vec<(&'static str, &'static str)>,
    /// Tables left out of tenant data exports (`Manifest::unexported_tables`, and the tables that `follow` them or are
    /// `handled_by` them).
    pub(crate) unexported_tables: Vec<&'static str>,
    /// Tables left out of a tenant's own view of its split / merge: [`unexported_tables`](Self::unexported_tables)
    /// and the tables `referenced` by one of them.
    pub(crate) withheld_tables: Vec<&'static str>,
    /// Split / merge policy of every module (`Manifest::relocation`).
    pub(crate) policies: super::relocate::Policies,
    /// Modules present in the binary but turned off (`AUTOXIDE_MODULES`) with their own migrations (dormant
    /// mode): deleting, exporting, moving, splitting and merging a
    /// tenant cover their tables too. `control_plane`, `retained` and `policies` already include their
    /// declarations.
    pub(crate) dormant: Vec<(&'static str, Migrator)>,
    /// What modules do before a tenant is erased for good (`BeforeTenantErased`): enabled modules' contributions,
    /// then turned-off modules' (`DormantContext::before_tenant_erased`), in registration order.
    pub(crate) erase_hooks: Vec<super::erasure::NamedEraseHook>,
}

/// How long a move waits for a migration run that holds the migration lock before it fails (and is retried).
const DORMANT_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

impl MoveSetup {
    pub(crate) fn fill(&self, setup: Setup) {
        let _ = self.0.set(setup);
    }

    /// Before copying a tenant from `source` to `target` (move, split, merge; a real run, never a dry run):
    /// every turned-off module whose tables exist at `source` OR `target` gets its migrations applied at both,
    /// so its tables exist with the same columns on both sides and travel with the tenant (dormant mode). A module that never ran on either database is left alone.
    pub(crate) async fn prepare_dormant(
        &self,
        source: &Database,
        target: &Database,
    ) -> Result<(), Error> {
        let mut needed = Vec::new();
        for (module, migrator) in &self.get()?.dormant {
            if installed_on(module, source).await? || installed_on(module, target).await? {
                needed.push(migrator);
            }
        }
        if needed.is_empty() {
            return Ok(());
        }
        // Cùng khoá với mọi đường migrate placement: không chạy chồng
        // một lượt `migrate up --all` đang áp dụng cùng migration trên cùng database.
        let lock = self.placements()?.lock(DORMANT_LOCK_WAIT).await?;
        let applied = async {
            for migrator in needed {
                for database in [source, target] {
                    migrator
                        .up(database)
                        .await
                        .map_err(|error| Error::internal(error.to_string()))?;
                }
            }
            Ok::<(), Error>(())
        }
        .await;
        super::placements::release(lock).await;
        applied
    }

    /// The modules whose tables a DRY RUN reads between `source` and `target` (it changes no schema): the
    /// enabled modules, and the turned-off modules that have tables on both databases. A turned-off module
    /// with tables at `source` only is returned in the second list: its rows are counted at `source`, and a
    /// real run creates its tables at `target` first.
    pub(crate) async fn dry_run_modules(
        &self,
        source: &Database,
        target: &Database,
    ) -> Result<(Vec<&'static str>, Vec<&'static str>), Error> {
        let setup = self.get()?;
        let mut both = setup.modules.clone();
        let mut source_only = Vec::new();
        for (module, _) in &setup.dormant {
            match (installed_on(module, source).await?, installed_on(module, target).await?) {
                (true, true) => both.push(module),
                (true, false) => source_only.push(*module),
                _ => {}
            }
        }
        Ok((both, source_only))
    }

    /// The migrator of scheduled backups (`Setup::backup_migrator`).
    pub(crate) fn backup_migrator(&self) -> Result<&Migrator, Error> {
        Ok(&self.get()?.backup_migrator)
    }

    /// Split / merge policy of every module.
    pub(crate) fn policies(&self) -> Result<super::relocate::Policies, Error> {
        Ok(self.get()?.policies.clone())
    }

    /// Migrations still missing at `database`, across every registered module.
    pub(crate) async fn pending(
        &self,
        database: &Database,
    ) -> Result<usize, crate::migration::MigrationError> {
        match self.get() {
            Ok(setup) => Ok(setup.migrator.pending(database).await?.len()),
            Err(_) => Ok(0),
        }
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

    /// Tables left out of a tenant's own view of its split / merge.
    pub(crate) fn withheld_tables(&self) -> Result<Vec<&'static str>, Error> {
        Ok(self.get()?.withheld_tables.clone())
    }

    /// The modules' hooks run before a tenant is erased for good.
    pub(crate) fn erase_hooks(&self) -> Result<&[super::erasure::NamedEraseHook], Error> {
        Ok(&self.get()?.erase_hooks)
    }

    /// Placement management, once every module has started.
    pub(crate) fn placements(&self) -> Result<super::Placements, Error> {
        Ok(self.get()?.placements.clone())
    }

    fn get(&self) -> Result<&Setup, Error> {
        self.0.get().ok_or_else(|| Error::internal("tenant moves are used before modules started"))
    }

    /// Every module's names, the turned-off modules too, and the control-plane tables: what deleting, exporting, moving,
    /// splitting and merging a tenant cover (dormant mode). A module whose tables do not exist in a database
    /// simply has no table there.
    pub(crate) fn tenant_tables(&self) -> Result<(Vec<&'static str>, Vec<&'static str>), Error> {
        let setup = self.get()?;
        let mut modules = setup.modules.clone();
        modules.extend(setup.dormant.iter().map(|(module, _)| *module));
        Ok((modules, setup.control_plane.clone()))
    }
}

/// The module is installed at `database`: its history table records at least one migration (the module ran
/// there and was not migrated all the way down).
async fn installed_on(module: &str, database: &Database) -> Result<bool, Error> {
    Ok(crate::migration::module_installed(database.read(), &format!("{module}_migrations")).await?)
}

/// An unfinished move to or from placement `placement`, if any.
pub(super) async fn unfinished_at<C: ConnectionTrait>(
    control: &C,
    placement: Uuid,
) -> Result<Option<Uuid>, Error> {
    let there = Condition::any()
        .add(Column::FromPlacementId.eq(placement))
        .add(Column::ToPlacementId.eq(placement));
    let found =
        Entity::find().filter(Column::State.is_in(UNFINISHED)).filter(there).one(control).await?;
    Ok(found.map(|moving| moving.id))
}

/// How many tenants still have a copy of their data at `placement` that a finished or aborted move left there.
pub(super) async fn copies_at<C: ConnectionTrait>(
    control: &C,
    placement: Uuid,
) -> Result<usize, Error> {
    let kept = Condition::all()
        .add(Column::State.eq(DONE))
        .add(Column::KeepSource.eq(true))
        .add(Column::FromPlacementId.eq(placement));
    let stuck = Condition::all()
        .add(Column::State.eq(ABORTED))
        .add(Column::Error.is_not_null())
        .add(Column::ToPlacementId.eq(placement));
    let left = Condition::any().add(kept).add(stuck);
    let tenants: std::collections::BTreeSet<Uuid> =
        Entity::find().filter(left).all(control).await?.iter().map(|run| run.tenant_id).collect();
    Ok(tenants.len())
}

/// Result of checking a move, before running it.
struct Checked {
    tenant: TenantRow,
    from: PlacementRow,
    to: PlacementRow,
    blockers: Vec<Error>,
    resume: Option<Model>,
    tables: Vec<TenantTableRows>,
    files: u64,
}

/// Moves tenants between placements. Published by the `kernel` module (`context.require::<TenantMoves>()`).
pub struct TenantMoves {
    registry: DatabaseRegistry,
    setup: MoveSetup,
    outbox: Outbox,
    jobs: JobQueue,
    /// Waits this long after setting `moving` before copying (tenant cache TTL + the maximum time of one
    /// request).
    settle: Duration,
    translations: Translations,
}

impl std::fmt::Debug for TenantMoves {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantMoves").field("settle", &self.settle).finish_non_exhaustive()
    }
}

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// An error with its root cause, for the operator to read (column `error`, log).
pub(super) fn describe(error: &Error) -> String {
    match std::error::Error::source(error) {
        Some(source) => format!("{}: {source}", error.code()),
        None => format!("{}: {}", error.code(), error.message()),
    }
}

impl TenantMoves {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        setup: MoveSetup,
        outbox: Outbox,
        jobs: JobQueue,
        request_timeout: Duration,
        translations: Translations,
    ) -> Self {
        let settle = Duration::from_secs(registry.config().cache_seconds) + request_timeout;
        TenantMoves { registry, setup, outbox, jobs, settle, translations }
    }

    fn control(&self) -> &Database {
        self.registry.control()
    }

    // Transaction ghi control-plane của database điều khiển: sổ khách qua record, bảng riêng của lượt dời vẫn qua
    // `transaction` bên trong.
    async fn begin_control(&self) -> Result<crate::db::GlobalTx, Error> {
        plane(self.control()).begin_write().await
    }

    // Đọc bản vừa commit (trước đây trên kết nối ghi): trạng thái khách quyết định lượt dời.
    async fn tenant_row(&self, id_or_slug: &str) -> Result<TenantRow, Error> {
        let plane = plane(self.control());
        let latest = plane.read_latest();
        let found = latest.find::<TenantRow>();
        let found = match id_or_slug.parse::<Uuid>() {
            Ok(id) => found.filter(TenantRow::ID.eq(id)),
            Err(_) => found.filter(TenantRow::SLUG.eq(id_or_slug.to_owned())),
        };
        found.one().await?.ok_or_else(|| errors::tenant_not_found(id_or_slug))
    }

    async fn placements(&self) -> Result<Vec<PlacementRow>, Error> {
        plane(self.control()).read_latest().find::<PlacementRow>().all().await
    }

    async fn unfinished(&self, tenant: Uuid) -> Result<Option<Model>, Error> {
        Ok(Entity::find()
            .filter(Column::TenantId.eq(tenant))
            .filter(Column::State.is_in(UNFINISHED))
            .one(self.control().write())
            .await?)
    }

    async fn database(&self, placement: &PlacementRow) -> Result<Database, Error> {
        self.registry
            .placement_database(PlacementId::from_uuid(placement.id))
            .await
            .map_err(|error| errors::tenant_move_unreachable(&placement.name, &error.message()))
    }
}

/// Runner of the job `kernel.move_tenant` (a control-database job, belonging to no tenant): runs the move
/// to completion. A rerun of the same job takes the lease of its earlier try immediately.
pub(crate) struct MoveTenantRunner(pub(crate) Arc<TenantMoves>);

#[async_trait::async_trait]
impl JobHandler for MoveTenantRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: MoveTenant =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let moved = self.0.run(payload.move_id, &job_runner(job)).await?;
        tracing::info!(move_id = %moved.id, state = %moved.state, "tenant move job finished");
        Ok(())
    }

    /// The job ran out of retries (its last attempt failed, or the worker stopped during it): marks the move as given
    /// up, so whoever follows it (MCP task, REST) sees it has stopped instead of `working` forever. The move stays in
    /// its current state; running it again continues. A move whose lease another party holds (CLI, another job) is
    /// still running: not given up.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        if let Ok(payload) = serde_json::from_value::<MoveTenant>(job.payload.clone()) {
            self.0.give_up(payload.move_id, &job_runner(job)).await;
        }
    }
}
