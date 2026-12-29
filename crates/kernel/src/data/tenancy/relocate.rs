//! Splitting / merging tenants: split an organization branch of
//! tenant T into a separate tenant T' in another database, or merge tenant T' into tenant T under a node,
//! **keeping primary keys and history unchanged**.
//!
//! - Each module declares how each of its tenant-level tables travels ([`Manifest::relocation`]): by node
//!   ([`TablePolicy::ByOrg`]), by parent row ([`TablePolicy::FollowParent`]), copied by the rows that point to
//!   them ([`TablePolicy::Referenced`]), whole tenant ([`TablePolicy::TenantWide`]), one row per tenant
//!   ([`TablePolicy::OnePerTenant`]), must be empty ([`TablePolicy::MustBeEmpty`]) or handled by the module
//!   ([`TablePolicy::Custom`]). An undeclared table the kernel knows for certain gets its policy from its shape (UUID
//!   `org_id` → by node, with a warning in the plan; job queue / outbox → must be empty; the kernel's throttle and nonce
//!   tables → stay); any other undeclared table blocks the run (`declared.rs`), so no row is left behind silently.
//! - One run is one `kernel_relocations` row (control plane) that goes through `planned` → `frozen` →
//!   `copied` → `verified` → `switched` → `cleaned` → `done` (or `failed`); each step is re-runnable
//!   (`autoxide tenant split --resume <id>`, job `kernel.relocate`). There is no transaction across the two
//!   databases: copying is ONE transaction at the target, switching is one transaction at the control
//!   database, and cleaning deletes at the source the rows that went (on a merge, the rows of the merged tenant
//!   except tables retained by law, its keys and its queues).
//! - Source and target must be two different databases (to move within the same database, use
//!   `autoxide tenant move` first). On a split, the new tenant has an ID equal to the ID of the branch root
//!   node (a tenant's root node has an ID equal to the tenant ID), so merging back returns every row
//!   to its old place.
//! - Only platform staff can run it (CLI, or REST with `dry_run` by default); a tenant only sends a
//!   request (`POST /api/v1/kernel/tenant/relocation-requests`), which goes into the platform staff's inbox.
//!
//! [`Manifest::relocation`]: crate::module::Manifest::relocation

mod combine;
mod custom;
mod declaration;
mod declared;
mod domains;
mod ending;
mod http;
mod jobs;
mod kernel_tables;
mod keys;
mod lease;
mod leftovers;
mod narrow;
mod plan;
mod policy;
mod prepare;
mod received;
mod records;
mod remap;
mod resolver;
mod run;
mod runner;
mod start;
mod steps;
mod store;

/// State of a split / merge only requested (nothing planned or copied yet).
pub(crate) use store::PLANNED as PLANNED_STATE;
pub(crate) use store::REQUESTED as REQUESTED_STATE;
/// States of a split / merge between planning and its end (rows may be travelling between databases).
pub(crate) use store::UNFINISHED as UNFINISHED_STATES;
pub(crate) use store::holds_tenants;
mod shares;
mod stray;

use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::TenantId;
use crate::access::{Permission, Risk};
use crate::config::Setting;
use crate::error::Error;
use crate::event::EventInfo;

pub use custom::{RelocateTable, RelocationCheck, RelocationContext, RelocationTx, TableReport};
pub use declaration::{CombineRow, OnMerge, OnSplit, Relocation, SealedColumn, TablePolicy};
pub(crate) use http::{RelocationRequestsWork, routes, tools};
pub(crate) use kernel_tables::kernel_relocation;
pub(crate) use leftovers::{left_at, left_of, leftovers_gone};
pub use narrow::Narrowed;
#[cfg(feature = "unstable")]
pub use narrow::NarrowedValue;
pub(crate) use policy::Policies;
pub use received::TenantSources;
pub(crate) use received::{received_from, sources_of};
#[cfg(feature = "unstable")]
pub use remap::MergeRemap;
pub(crate) use run::Wiring;
pub use run::{RelocationInput, TenantRelocations};
pub(crate) use store::UNFINISHED as RELOCATION_UNFINISHED;
#[cfg(feature = "unstable")]
pub use stray::StrayUnit;

/// Splits / merges tenants (platform staff only).
pub(crate) const TENANTS_RELOCATE: Permission = Permission::new(
    "kernel.tenants.relocate",
    "Split a branch of a tenant into a tenant of its own, or merge a tenant into another (platform \
     staff only); the tenants answer 503 while it runs.",
)
.with_risk(Risk::Destructive);

/// A tenant administrator sends a split / merge request to platform staff.
pub(crate) const RELOCATIONS_REQUEST: Permission = Permission::new(
    "kernel.relocations.request",
    "Ask the platform staff to split a branch of your tenant into a tenant of its own, or to merge \
     tenants.",
);

pub(crate) const RELOCATION_STARTED: EventInfo = EventInfo::of::<steps::Started>(
    "A split or merge of tenants started; the tenant answers 503 until it is done.",
);
pub(crate) const RELOCATION_FINISHED: EventInfo = EventInfo::of::<steps::Finished>(
    "A split or merge of tenants finished: the rows moved to the target tenant.",
);
pub(crate) const RELOCATION_FAILED: EventInfo = EventInfo::of::<steps::Failed>(
    "A split or merge of tenants stopped before changing anything; the tenant works again.",
);

pub(crate) const STRAY_UNITS_ATTACHED: EventInfo = EventInfo::of::<stray::StrayUnitsAttached>(
    "An operator attached the rows of one table that named a unit outside the organization tree to a unit of it.",
);

/// Waits until the due outbox / jobs of the tenants of the run are empty before copying.
pub(crate) const DRAIN_SECONDS: Setting = Setting::new(
    "AUTOXIDE_RELOCATION_DRAIN_SECONDS",
    "Seconds a split or merge of tenants waits for the queued events and due jobs of the tenant (a merge: of both \
     tenants) to run before it gives up (1 to 86400).",
)
.with_default("300");

/// Job kind that runs a split / merge started through REST.
pub(crate) const RELOCATE: &str = "kernel.relocate";

// Tách hay gộp.
/// Split or merge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelocationKind {
    /// A branch of the organization tree becomes a tenant of its own.
    Split,
    /// A tenant joins another tenant under one of its units.
    Merge,
}

impl RelocationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RelocationKind::Split => "split",
            RelocationKind::Merge => "merge",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "split" => Some(RelocationKind::Split),
            "merge" => Some(RelocationKind::Merge),
            _ => None,
        }
    }
}

/// A split / merge run that is switching (the `switch` step).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RelocationSwitch {
    pub kind: RelocationKind,
    /// The tenant whose data leaves (the tenant a branch is split from; the tenant being merged).
    pub source: TenantId,
    /// The receiving tenant (the new tenant on a split; the receiving tenant on a merge).
    pub target: TenantId,
}

/// Work a module must do SYNCHRONOUSLY when a split / merge run switches:
/// it runs inside the transaction of the `switch` step at the control database, BEFORE the new tenant becomes
/// active. On error the whole transaction is dropped: the new tenant does not open, and the run stops at the
/// previous step and can be re-run. Used for security policy keyed by tenant ID at the control database (e.g.
/// the permission fence of `auth`), which must take effect from the very first request to the new tenant.
/// Must be re-runnable.
///
/// `control` is a handle over every tenant on that transaction (the `db` layer: `find`, `insert`, `sql`…): write the
/// module's rows for the tenants of `relocation` through it, never commit or open another transaction. Whatever
/// the hook writes commits or rolls back with the switch.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SwitchHook: Send + Sync {
    async fn switch(
        &self,
        control: &crate::db::AllTenantsTx,
        relocation: &RelocationSwitch,
    ) -> Result<(), Error>;
}

/// Something that blocks a split or merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct RelocationBlocker {
    /// Stable code, the same as the error a real run would answer.
    #[schema(example = "tenancy.relocation_same_database")]
    pub code: String,
    pub message: String,
}

/// Rows that cannot move as they are: a reference across the boundary or a unique value taken in
/// the target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct RelocationConflict {
    #[schema(example = "content_entries")]
    pub table: String,
    /// `reference` (a row that stays points to a row that goes, or the other way), `unique` (the
    /// target tenant, or for a value unique across tenants any row of the target database, already has the value),
    /// `one_per_tenant` (both tenants have their row of a table with one row per tenant, not declared as such),
    /// `taken` (another tenant of the target database holds the primary key) or a code of the module.
    #[schema(example = "unique")]
    pub code: String,
    pub message: String,
    /// Rows in conflict.
    pub count: u64,
    /// Keys of the first rows in conflict (at most 20).
    pub rows: Vec<String>,
}

impl RelocationConflict {
    pub fn new(
        table: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
        rows: Vec<String>,
    ) -> Self {
        let count = rows.len() as u64;
        RelocationConflict {
            table: table.into(),
            code: code.into(),
            message: message.into(),
            count,
            rows: rows.into_iter().take(20).collect(),
        }
    }
}

/// Something the operator should know; it does not block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct RelocationWarning {
    #[schema(example = "shop_notes")]
    pub table: String,
    #[schema(example = "relocation_policy_inferred")]
    pub code: String,
    pub message: String,
}

impl RelocationWarning {
    /// A warning about `table`. `code` starts with the module's name; `message` says what happens and what to do.
    pub fn new(
        table: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        RelocationWarning { table: table.into(), code: code.into(), message: message.into() }
    }
}

/// What happens to one table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct RelocationTable {
    #[schema(example = "ledger_entries")]
    pub table: String,
    /// The policy of the table: `by_org`, `org_tree`, `follow_parent`, `referenced`,
    /// `follow_leaving`, `shared_from_above`, `by_record`, `held_by`, `tenant_wide`, `one_per_tenant`, `must_be_empty`,
    /// `handled_by` or `custom`.
    #[schema(example = "follow_parent")]
    pub policy: String,
    /// `move` (copied to the target, then deleted from the source), `copy` (the source keeps
    /// them too), `stay`, `drain` (due queue rows that must run first), `drop` (merge: the receiving tenant has its
    /// own row of a table with one row per tenant, which stays; the merged tenant's rows are dropped), `combine` (merge:
    /// the module folds the merged tenant's row into the receiving tenant's) or `custom`.
    #[schema(example = "move")]
    pub action: String,
    /// Rows concerned.
    pub rows: u64,
    /// Merge: rows whose key the target already has, such as the copy made when the tenant was split. They are not
    /// copied: the target's rows stay as they are. For a table with one row per tenant: 1 when the target has its own.
    pub existing: u64,
    /// Split, action `move`: of `rows`, those the source keeps as well because something that stays uses them (a file two
    /// records share, a category of a unit above the branch): copied, not moved.
    #[serde(default)]
    #[schema(required)]
    pub kept: u64,
    /// Action `drain`: jobs waiting for a later time that go with their record and run at the target.
    #[serde(default)]
    #[schema(required)]
    pub scheduled: u64,
}

/// What a split or merge would do (dry run). Nothing is changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct RelocationPlan {
    pub kind: RelocationKind,
    /// Tenant whose rows go.
    pub source_tenant_id: Uuid,
    #[schema(example = "acme")]
    pub source: String,
    /// Tenant that receives them (split: the new tenant, its id is the id of the branch unit).
    pub target_tenant_id: Uuid,
    #[schema(example = "acme-north")]
    pub target: String,
    /// Split: the root unit of the branch. Merge: the unit of the receiving tenant the merged
    /// tenant goes under.
    pub org_id: Uuid,
    /// Placement (database) of the target; left out of a tenant's own view.
    #[schema(example = "acme-north-db")]
    pub placement: Option<String>,
    /// `true` when nothing blocks and there is no conflict. In a tenant's own view of its request, conflicts and
    /// blocking reasons about tables its data export leaves out are replaced by one blocker
    /// `tenancy.relocation_withheld` (no count; `ready` stays as it was).
    pub ready: bool,
    pub blocking: Vec<RelocationBlocker>,
    pub conflicts: Vec<RelocationConflict>,
    pub warnings: Vec<RelocationWarning>,
    /// Every tenant-level table, in copy order (a tenant's own view leaves out the tables its data export leaves
    /// out, and `rows` then counts without them).
    pub tables: Vec<RelocationTable>,
    /// Rows that move or are copied.
    pub rows: u64,
}

/// A split or merge of tenants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantRelocation {
    pub id: Uuid,
    pub kind: RelocationKind,
    /// `requested` (asked by the tenant, waiting for the platform staff), `planned`, `frozen`
    /// (the tenants answer 503), `copied`, `verified`, `switched`, `cleaned`, `done` or `failed`.
    #[schema(example = "done")]
    pub state: String,
    pub source_tenant_id: Uuid,
    pub target_tenant_id: Option<Uuid>,
    pub org_id: Option<Uuid>,
    /// Placement of the target. A tenant's own view has only the one it asked for, until the run starts.
    pub placement: Option<String>,
    pub reason: String,
    /// The plan made when it started (or when it was requested).
    pub plan: Option<RelocationPlan>,
    /// Rows of each table's part at the target (after `copied`): the same numbers whether the copy ran once or was
    /// resumed after a stop.
    pub tables: Vec<super::TenantTableRows>,
    /// Why the last run stopped; running it again resumes it.
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// Error of the split / merge part (stable code, translation in `crates/kernel/locales/vi.json`).
pub(crate) mod errors {
    use crate::error::Error;

    /// The freeze step of a merge found conflicts the plan did not have: a tenant wrote rows after the plan.
    pub fn conflict_after_plan(count: usize) -> Error {
        Error::conflict(
            "tenancy.relocation_conflict_after_plan",
            "The merge stopped before copying anything: {count} conflicts appeared after the plan (rows either tenant \
             wrote since). Ask for a dry run to see them, resolve them, then start the merge again.",
        )
        .with_param("count", count)
    }

    /// Tables of a module whose fate the kernel cannot know for certain: a run could leave their rows behind.
    pub fn table_undeclared(module: &str, tables: &[String]) -> Error {
        Error::conflict(
            "tenancy.relocation_table_undeclared",
            "Module `{module}` does not say how these tables travel when a tenant is split or merged, so their rows \
             could be left behind or lost: {tables}. Declare each of them in the module's `Manifest::relocation` \
             (`follow`, `stay`, `one_per_tenant`, `ephemeral`…), deploy that version, then try again.",
        )
        .with_param("module", module)
        .with_param("tables", tables.join(", "))
    }

    /// Columns a declaration names that its tables do not have: SQLite reads such a name as a text constant, so the
    /// condition would silently match no row.
    pub fn columns_invalid(module: &str, columns: &[String]) -> Error {
        Error::conflict(
            "tenancy.relocation_columns_invalid",
            "The `Manifest::relocation` of module `{module}` names columns its tables do not have, or an `org_id` that \
             is not a UUID: {columns}. Fix the module's declaration, deploy that version, then try again.",
        )
        .with_param("module", module)
        .with_param("columns", columns.join(", "))
    }

    /// A table that travels with the rows of another one that cannot lead it.
    pub fn parent_invalid(table: &str, parent: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_parent_invalid",
            "Table `{table}` is declared to travel with `{parent}`, which cannot lead it: `{parent}` must be created \
             before `{table}`, must not travel with it in turn, and must hold rows the kernel copies. Fix the \
             module's `Manifest::relocation`.",
        )
        .with_param("table", table)
        .with_param("parent", parent)
    }

    /// A table retained by law whose rows a merge would drop together with the row they follow.
    pub fn retained_follower(table: &str, parent: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_retained_follower",
            "Table `{table}` is retained by law, but its rows follow `{parent}`, whose row a merge can drop with them. \
             Declare `{parent}` with `Relocation::one_per_tenant_combined`, or `{table}` another way.",
        )
        .with_param("table", table)
        .with_param("parent", parent)
    }

    /// A table declared `one_per_tenant` that can hold several rows of a tenant.
    pub fn not_one_per_tenant(table: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_not_one_per_tenant",
            "Table `{table}` is declared to hold one row per tenant, but no unique key of `tenant_id` alone keeps it \
             so; a merge could drop rows. Add that key, or declare the table another way in the module's \
             `Manifest::relocation`.",
        )
        .with_param("table", table)
    }

    pub fn conflict(count: usize, id: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_conflict",
            "The split or merge cannot run: {count} conflicts, see the report of run `{id}`.",
        )
        .with_param("count", count)
        .with_param("id", id)
    }

    pub fn in_progress(id: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_in_progress",
            "This tenant has a split or merge that is not finished (`{id}`). Wait until it is done, resume it with \
             `--resume`, or cancel it before it switches the tenants (`tenant relocation-cancel`).",
        )
        .with_param("id", id)
    }

    /// Whether `error` only says that another party has the run (or another run has the tenant).
    pub fn is_held(error: &Error) -> bool {
        error.code() == "tenancy.relocation_in_progress"
    }

    /// Whether running the step again cannot clear `error`: a rule refuses the run (a unit that is gone, a tree too deep, a
    /// slug taken), as opposed to a database out of reach, a tenant or a run held by another party, a schema about to be
    /// migrated, a copy to compare again, or a step that only puts itself off.
    pub fn is_lasting(error: &Error) -> bool {
        use crate::error::ErrorKind::{Conflict, Forbidden, NotFound, Validation};
        let refusal = matches!(error.kind(), Conflict | Validation | NotFound | Forbidden);
        let passing = [
            "tenancy.relocation_not_active",
            "tenancy.relocation_schema_differs",
            "tenancy.relocation_count_mismatch",
            "tenancy.relocation_files_missing",
            "tenant_placement_behind",
        ];
        refusal
            && !is_held(error)
            && !passing.contains(&error.code())
            && crate::job::defer::Deferred::of(error).is_none()
    }

    /// The request of a tenant was carried out already, and that run has ended.
    pub fn request_closed(id: &str, state: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_request_closed",
            "The request `{id}` was already carried out and its run has ended (`{state}`). Start the split or merge \
             again without `request_id`.",
        )
        .with_param("id", id)
        .with_param("state", state)
    }

    /// Why a run cancelled by an operator is `failed`.
    pub fn cancelled() -> Error {
        Error::conflict(
            "tenancy.relocation_cancelled",
            "The split or merge was cancelled before it switched the tenants; nothing moved.",
        )
    }

    /// The run did not start yet, has switched, or (a merge) has written its rows into the receiving tenant.
    pub fn not_cancellable(id: &str, state: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_not_cancellable",
            "The split or merge `{id}` (`{state}`) cannot be cancelled: only a started run can, until it switches the \
             tenants, and a merge only until its rows are in the receiving tenant. Resume it with `--resume` to finish \
             it.",
        )
        .with_param("id", id)
        .with_param("state", state)
    }

    /// A run still planned a day after `start`. `reason`: what it last waited for.
    pub fn expired(reason: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_expired",
            "The split or merge was planned more than a day ago and did not start: {reason}. Nothing changed. Start a \
             new one.",
        )
        .with_param("reason", reason)
    }

    pub fn not_found(id: &str) -> Error {
        Error::not_found("tenancy.relocation_not_found", "There is no split or merge `{id}`.")
            .with_param("id", id)
    }

    pub fn org_invalid(org: &str, tenant: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_org_invalid",
            "Unit `{org}` is not a unit below the root of tenant `{tenant}`.",
        )
        .with_param("org", org)
        .with_param("tenant", tenant)
    }

    pub fn same_database(placement: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_same_database",
            "The target placement `{placement}` is the database of the source tenant. Split into \
             another database, or move one tenant first with `{program} tenant move`.",
        )
        .with_param("placement", placement)
    }

    pub fn tenant_exists(id: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_tenant_exists",
            "A tenant with id `{id}` already exists, so the branch cannot become a tenant with \
             that id.",
        )
        .with_param("id", id)
    }

    /// What a failed split left cannot be told from a copy of the tenant that the branch became since.
    pub fn left_copy(id: &str, tenant: &str, placement: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_left_copy",
            "The branch of the run `{id}` was split again and is the tenant `{tenant}`, at another placement. Delete what \
             the run left with `{program} tenant purge-copy {tenant} --placement {placement}`.",
        )
        .with_param("id", id)
        .with_param("tenant", tenant)
        .with_param("placement", placement)
    }

    pub fn not_active(tenant: &str, status: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_not_active",
            "Tenant `{tenant}` is `{status}`; only an active tenant can be split or merged.",
        )
        .with_param("tenant", tenant)
        .with_param("status", status)
    }

    pub fn platform() -> Error {
        Error::conflict(
            "tenancy.relocation_platform",
            "The platform tenant cannot be split or merged.",
        )
    }

    pub fn cycle(tenant: &str) -> Error {
        Error::conflict(
            "tenancy.relocation_cycle",
            "Tenant `{tenant}` is below the tenant being merged; merge in the other direction.",
        )
        .with_param("tenant", tenant)
    }

    pub fn schema_differs(placement: &str, pending: usize) -> Error {
        Error::conflict(
            "tenancy.relocation_schema_differs",
            "The database of placement `{placement}` misses {pending} migrations. Run \
             `{program} migrate up --all` first.",
        )
        .with_param("placement", placement)
        .with_param("pending", pending)
    }

    pub fn drain_timeout(rows: u64) -> Error {
        Error::conflict(
            "tenancy.relocation_drain_timeout",
            "{rows} queued events or due jobs of the tenants of this run did not run in time; the tenants work \
             again. Try later, or raise AUTOXIDE_RELOCATION_DRAIN_SECONDS.",
        )
        .with_param("rows", rows)
    }

    /// Rows going that the target database refuses: their key or unique value is taken there, or two of them share one.
    pub fn rows_refused(table: &str, rows: u64) -> Error {
        Error::conflict(
            "tenancy.relocation_rows_refused",
            "Table `{table}`: {rows} rows cannot be written at the target, because another row there already has their \
             key or unique value, or two of them would share one. The run fails and the tenants serve again; change those rows on one \
             side (a dry run lists them), then start a new run.",
        )
        .with_param("table", table)
        .with_param("rows", rows)
    }

    pub fn count_mismatch(table: &str, source: u64, target: u64) -> Error {
        Error::conflict(
            "tenancy.relocation_count_mismatch",
            "Table `{table}`: {source} rows should be in the target, {target} are. Run the split \
             or merge again to copy again.",
        )
        .with_param("table", table)
        .with_param("source", source)
        .with_param("target", target)
    }

    pub fn files_missing(files: usize) -> Error {
        Error::conflict(
            "tenancy.relocation_files_missing",
            "{files} file(s) that go are not in the target's file storage. Run the split or merge again to copy again.",
        )
        .with_param("files", files)
    }
}

#[cfg(test)]
#[path = "relocate/handler_tests.rs"]
mod handler_tests;
