//! What a module does itself for a `Custom` table of a split / merge ([`RelocateTable`]), and what it is told about
//! the run ([`RelocationContext`]).

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use std::sync::Arc;
use uuid::Uuid;

use super::RelocationConflict;
use super::RelocationKind;
use super::RelocationWarning;
use crate::database::Database;
use crate::db::TenantTx;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantContext, TenantId};

/// What a module does itself for one table ([`TablePolicy::Custom`](super::TablePolicy::Custom)). Every function
/// is re-runnable: [`copy_into`](Self::copy_into) writes in batches, each in its own transaction at the target,
/// and may stop midway (the run then fails and is run again); [`clean_from`](Self::clean_from) deletes at the
/// source in batches, each in its own transaction, only rows that already exist at the target. Read the source with
/// [`RelocationContext::source_snapshot`].
///
/// Implement `plan`, `copy_into` and `clean_from`.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait RelocateTable: Send + Sync {
    /// Number of rows that will go, conflicts, warnings; changes nothing. Count with a counting query, never by
    /// reading every row.
    async fn plan(&self, context: &RelocationContext) -> Result<TableReport, Error>;

    /// Runs before the kernel writes anything at the target in the copy step: refuse here (read only) whatever would
    /// make [`copy_into`](Self::copy_into) fail for good — tampered data, unfinished work of the module — so a failed
    /// check leaves the target untouched. Default: nothing.
    async fn check(&self, _context: &RelocationContext) -> Result<(), Error> {
        Ok(())
    }

    /// Writes the table's part to the target, rows written with the receiving tenant's ID; returns the number of rows
    /// of the part that are at the target once it returns (written now, or skipped because already there), so a run
    /// that is run again reports the same numbers as one that never stopped. Runs after the kernel committed the tables it copies itself. Read the source in batches (keyset on an
    /// indexed column) and write each batch in its own short transaction opened with
    /// [`RelocationContext::begin_target`]: a tenant's table can hold millions of rows. Fetch keys and do other work of
    /// your own before opening a transaction (on SQLite it holds the only write connection).
    ///
    /// Re-runnable: when it fails midway, the run is run again and this is called again from the start; it must then
    /// leave exactly one copy of each row — skip what an earlier call already wrote (on a split the kernel first
    /// deletes every row of the new tenant, except its keys).
    async fn copy_into(&self, context: &RelocationContext) -> Result<u64, Error>;

    /// Deletes at the source the part that has moved; returns the number of rows deleted. Runs after the kernel
    /// committed the cleaning of the tables it handles. Delete in batches, each in its own short transaction opened
    /// with [`RelocationContext::begin_source`] (fetch the batch's keys before opening it): a merged tenant's table
    /// can hold millions of rows. Re-runnable: when it fails midway, the step is run again and this is called again;
    /// delete what is left.
    async fn clean_from(&self, context: &RelocationContext) -> Result<u64, Error>;
}

// Bảng lịch sử migration của module có dòng: database đã chạy module. Đọc qua pool đọc như `moves.rs`: lịch sử
// migration chỉ đổi lúc triển khai, bản sao trễ vài giây không đổi kết quả; không chiếm kết nối ghi duy nhất của
// SQLite (một check đang giữ transaction ghi gọi hàm này sẽ không tự chờ chính mình).
async fn has_module(database: &Database, module: &str) -> Result<bool, Error> {
    let history = format!("{module}_migrations");
    Ok(crate::migration::module_installed(database.read(), &history).await?)
}

/// A check of a whole split / merge run that no single table answers, e.g. a cap the receiving tenant would exceed
/// once the merged tenant's rows arrive. Contributed in `start` (`contribute::<dyn RelocationCheck>`), and by a
/// turned-off module in `Module::dormant` (`DormantContext::relocation_check`): then the kernel asks it only when the
/// source database has the module's tables, and the target may lack them
/// ([`RelocationContext::target_has_module`]). Read only.
///
/// The kernel asks it in the dry run and when the run starts (each refusal is a blocking reason of the plan, in the
/// caller's language; the first one stops the start), then again at the end of the freeze step, when the tenants take
/// no more writes: a refusal there ends the run as `failed` before anything is copied, and the tenants are served
/// again.
///
/// The same trait narrows what a merge brings ([`narrow`](Self::narrow)): a merge never widens access, recipients or
/// ways to sign in at the receiving tenant. And it completes what a split brings ([`complete_split`](Self::complete_split)):
/// a restriction kept in a row outside the branch must not end for the people who go.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait RelocationCheck: Send + Sync {
    /// Whether the check has anything to say about runs of `kind`; the kernel skips the work of preparing the
    /// context (on a split: reading the IDs of every row that goes) when no check applies. Default: every kind.
    fn applies(&self, _kind: RelocationKind) -> bool {
        true
    }

    /// Why the run cannot go, each an error with the module's code and the numbers the operator needs to fix it
    /// (translated like any error); empty when it can. `Err` only when the check itself fails (database error).
    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error>;

    /// Work about one tenant of the run that must be done before its rows travel or meet those of another tenant, because the
    /// module could not tell afterwards (erasing what is left of somebody who deleted their account: the proof says nothing
    /// about rows that arrive later). Asked for the source tenant and, on a merge, the receiving one, while they
    /// are still served; nothing is copied yet. Record events or queue due jobs for `tenant`, not more than once if asked
    /// again (a run that did not go on within minutes asks again): the freeze step waits until they ran. Returns whether there was
    /// such work. An error leaves the run `planned`, with the tenants served; its job tries again every few minutes. Asked
    /// whatever [`applies`](Self::applies) answers. Default: nothing.
    async fn before_freeze(&self, _tenant: &TenantContext) -> Result<bool, Error> {
        Ok(false)
    }

    /// Merge only: what the module takes away from its own rows on their way to the receiving tenant. What was in
    /// effect across the whole merged tenant takes effect in its branch only (its old root unit,
    /// [`merged_root`](RelocationContext::merged_root)); what cannot be limited to the branch does not come; when
    /// leaving it behind would do harm, refuse the merge in [`refusals`](Self::refusals) instead and say what to do
    /// first. Read both tenants through [`source_latest`](RelocationContext::source_latest) and
    /// [`target_latest`](RelocationContext::target_latest); the answer must depend on them alone.
    ///
    /// Asked for the plan (which shows its warnings), at the end of the freeze step and by the copy step; an error in
    /// the last two ends the run as `failed` with nothing copied. Default: nothing.
    async fn narrow(&self, _context: &RelocationContext) -> Result<super::Narrowed, Error> {
        Ok(super::Narrowed::default())
    }

    /// Split only: what the operator should know about the module's rows at the new tenant, for the plan. Asked whatever
    /// [`applies`](Self::applies) answers. Default: nothing.
    async fn split_warnings(
        &self,
        _context: &RelocationContext,
    ) -> Result<Vec<RelocationWarning>, Error> {
        Ok(Vec::new())
    }

    /// Split only: writes the rows the new tenant needs beyond those its tables' policies bring. `created` is the new
    /// tenant in the transaction of the copy step (never commit it), once every row the kernel copies is there; read the
    /// source with [`source_latest`](RelocationContext::source_latest), which takes no writes by then. A copy that runs
    /// again starts from an empty new tenant, so write as if it were the first time. Nothing is
    /// written on an error: a refusal (`Conflict`, `Validation`, `NotFound`, `Forbidden`) ends the run as `failed`, any
    /// other one leaves it at the copy step, to be run again. Asked whatever [`applies`](Self::applies) answers. Default: nothing.
    async fn complete_split(
        &self,
        _context: &RelocationContext,
        _created: &TenantTx,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Merge only: brings the module's rows at the receiving tenant in line with those that arrived, when a row both tenants
    /// have must not simply stay as it was there (a file that a record of the merged tenant keeps hidden). `receiving` is
    /// the receiving tenant in the transaction of the copy step (never commit it), once every row the kernel copies is
    /// there; read the merged tenant with [`source_latest`](RelocationContext::source_latest). Applied exactly once. Never
    /// widen what the receiving tenant allows. An error ends the run as `failed` with nothing copied. Asked whatever
    /// [`applies`](Self::applies) answers. Default: nothing.
    async fn complete_merge(
        &self,
        _context: &RelocationContext,
        _receiving: &TenantTx,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Split only, the other side of [`complete_split`](Self::complete_split): keeps at the source tenant what must not
    /// leave with the branch. `source` is the source tenant in the transaction of the clean step (never commit it), before
    /// the rows that went are deleted: a row changed so that it no longer belongs to the branch stays, and new rows may be
    /// written. [`moved`](RelocationContext::moved) still names a row that stays this way, so its files and audit entries go
    /// with the branch: for such a row write a new one. Runs again after an interruption, then without the rows of the branch if they were already deleted. An
    /// error stops the run at the clean step, to be run again. Asked whatever [`applies`](Self::applies) answers. Default:
    /// nothing.
    async fn keep_on_split(
        &self,
        _context: &RelocationContext,
        _source: &TenantTx,
    ) -> Result<(), Error> {
        Ok(())
    }
}

/// Plan of one `Custom` table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableReport {
    pub rows: u64,
    pub conflicts: Vec<RelocationConflict>,
    pub warnings: Vec<String>,
}

impl TableReport {
    pub fn rows(rows: u64) -> Self {
        TableReport { rows, ..TableReport::default() }
    }
}

// Nhãn `module` của số đo `kernel_all_tenant_queries` cho các handle quét mọi khách mà việc tách / gộp mở.
const RELOCATION_METRIC: &str = "relocation";

/// Why a split / merge reads the source and writes the target across every tenant of a database.
const RELOCATION: crate::tenancy::CrossTenant = crate::tenancy::CrossTenant::new(
    "kernel.relocation",
    "Read the source and copy into or clean the target of a tenant split or merge.",
);

/// What a `Custom` table needs to know about the split / merge run.
#[derive(Clone)]
pub struct RelocationContext {
    id: Uuid,
    kind: RelocationKind,
    source_tenant: TenantId,
    target_tenant: TenantId,
    source: Database,
    target: Database,
    org: OrgId,
    travel: Arc<super::records::Travel>,
    /// Merge remaps of the run (filled once the hooks answered).
    remaps: Arc<super::remap::Remaps>,
    /// Merge: the receiving tenant.
    receiving: Option<TenantContext>,
    /// The party that runs the step; `None` for a plan, which writes nothing.
    lease: Option<super::lease::Lease>,
    /// Whether the source / the target database is the control database.
    source_at_control: bool,
    target_at_control: bool,
}

/// A write transaction of one batch of a `Custom` table ([`RelocationContext::begin_target`],
/// [`RelocationContext::begin_source`]): it commits only while the party that runs the step still holds the run. Read and
/// write through it as through [`AllTenantsTx`](crate::db::AllTenantsTx).
pub struct RelocationTx {
    tx: crate::db::AllTenantsTx,
    held: Option<(super::lease::Lease, bool)>,
}

impl std::ops::Deref for RelocationTx {
    type Target = crate::db::AllTenantsTx;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

impl RelocationTx {
    /// Commits the batch. Nothing is committed and the error is `tenancy.relocation_in_progress` once another party took
    /// the run over: hand it back.
    pub async fn commit(self) -> Result<(), Error> {
        match self.held {
            Some((lease, at_control)) => lease.commit(self.tx.transaction, at_control).await,
            None => self.tx.commit().await,
        }
    }

    /// Rolls the batch back (dropping it does the same).
    pub async fn rollback(self) -> Result<(), Error> {
        self.tx.rollback().await
    }
}

impl RelocationContext {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: Uuid,
        kind: RelocationKind,
        source_tenant: TenantId,
        target_tenant: TenantId,
        source: Database,
        target: Database,
        org: OrgId,
        travel: super::records::Travel,
    ) -> Self {
        RelocationContext {
            id,
            kind,
            source_tenant,
            target_tenant,
            source,
            target,
            org,
            travel: Arc::new(travel),
            remaps: Arc::default(),
            receiving: None,
            lease: None,
            source_at_control: false,
            target_at_control: false,
        }
    }

    pub(crate) fn receiving(mut self, tenant: TenantContext) -> Self {
        self.receiving = Some(tenant);
        self
    }

    /// This context for a step that writes, run by the holder of `lease`.
    pub(super) async fn held_by(mut self, lease: super::lease::Lease) -> Result<Self, Error> {
        self.source_at_control = lease.at_control(&self.source).await?;
        self.target_at_control = lease.at_control(&self.target).await?;
        self.lease = Some(lease);
        Ok(self)
    }

    /// `tx`, a transaction on the target database, to commit only while the party still holds the run.
    pub(super) fn held_at_target(&self, tx: crate::db::AllTenantsTx) -> RelocationTx {
        RelocationTx { tx, held: self.lease.clone().map(|lease| (lease, self.target_at_control)) }
    }

    /// Like [`held_at_target`](Self::held_at_target), on the source database.
    pub(super) fn held_at_source(&self, tx: crate::db::AllTenantsTx) -> RelocationTx {
        RelocationTx { tx, held: self.lease.clone().map(|lease| (lease, self.source_at_control)) }
    }

    /// The party that runs the step still holds the run: asked in loops that write outside one transaction.
    pub(super) async fn hold(&self) -> Result<(), Error> {
        match &self.lease {
            Some(lease) => lease.hold().await,
            None => Ok(()),
        }
    }

    pub(crate) fn set_remaps(&mut self, remaps: super::remap::Remaps) {
        self.remaps = Arc::new(remaps);
    }

    pub(crate) fn remaps(&self) -> &super::remap::Remaps {
        &self.remaps
    }

    /// ID of the split / merge run.
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn kind(&self) -> RelocationKind {
        self.kind
    }

    /// The tenant whose data leaves (T on a split, T' on a merge).
    pub fn source_tenant(&self) -> TenantId {
        self.source_tenant
    }

    /// The tenant that receives the data (T' on a split, T on a merge).
    pub fn target_tenant(&self) -> TenantId {
        self.target_tenant
    }

    /// The source tenant's rows as last committed, never from a lagging read replica: for what a run decides.
    pub fn source_latest(&self) -> crate::db::TenantLatest<'_> {
        crate::db::TenantDb::on(&self.source, self.source_tenant).read_latest()
    }

    /// The target tenant's rows as last committed, like [`source_latest`](Self::source_latest). On a merge its database
    /// may lack the tables of a turned-off module ([`target_has_module`](Self::target_has_module)).
    pub fn target_latest(&self) -> crate::db::TenantLatest<'_> {
        crate::db::TenantDb::on(&self.target, self.target_tenant).read_latest()
    }

    /// Merge: the roles the receiving tenant shares records with now (`ShareSubject::Role`). Whoever comes with one of
    /// these roles would see those records, whatever unit they hold it at.
    pub async fn target_shares_with_roles(&self) -> Result<Vec<Uuid>, Error> {
        super::shares::roles(self).await
    }

    /// Merge: the unit the merged tenant becomes at the receiving tenant, its old root (a tenant's root unit has the ID
    /// of the tenant). What had effect across the merged tenant belongs there.
    pub fn merged_root(&self) -> OrgId {
        crate::tenancy::root_of(self.source_tenant)
    }

    /// Merge: the receiving tenant, to ask another module about it through its trait (a setting…). `None` on a split:
    /// the new tenant does not exist yet.
    pub fn receiving_tenant(&self) -> Option<&TenantContext> {
        self.receiving.as_ref()
    }

    /// Database of the source tenant.
    pub fn source(&self) -> &Database {
        &self.source
    }

    /// Database of the target tenant.
    pub fn target(&self) -> &Database {
        &self.target
    }

    /// Whether the source database has the tables of module `module` (its migration history). A turned-off module's
    /// tables may exist at one end of the run only: a database that never ran the module holds none of its rows.
    pub async fn source_has_module(&self, module: &str) -> Result<bool, Error> {
        has_module(&self.source, module).await
    }

    /// Like [`source_has_module`](Self::source_has_module), for the target database.
    pub async fn target_has_module(&self, module: &str) -> Result<bool, Error> {
        has_module(&self.target, module).await
    }

    /// A read-only `Snapshot` of the source database across every tenant that sees every
    /// committed change (never a lagging read replica), the way the kernel reads the source when it copies the
    /// tables it handles. It can be open while the target transaction is, even when source and target are the
    /// same database. The source tenant takes no writes from the moment it is frozen, before the copy step.
    /// Filter by [`source_tenant`](Self::source_tenant) yourself.
    pub async fn source_snapshot(&self) -> Result<crate::db::AllTenantsSnapshot, Error> {
        crate::db::AllTenants::counted(&self.source, RELOCATION_METRIC, &RELOCATION)
            .begin_fresh_snapshot()
            .await
    }

    /// A read-only `Snapshot` of the target database across every tenant that sees every committed change, like
    /// [`source_snapshot`](Self::source_snapshot). Filter by [`target_tenant`](Self::target_tenant) yourself.
    pub async fn target_snapshot(&self) -> Result<crate::db::AllTenantsSnapshot, Error> {
        crate::db::AllTenants::counted(&self.target, RELOCATION_METRIC, &RELOCATION)
            .begin_fresh_snapshot()
            .await
    }

    /// Opens a write transaction at the target database across every tenant, for one batch of
    /// [`RelocateTable::copy_into`]. Keep it short: write a batch, commit, open the next; never two at once. An error
    /// (`tenancy.relocation_in_progress`), here or at the commit, once another party took the run over: hand it back.
    pub async fn begin_target(&self) -> Result<RelocationTx, Error> {
        self.hold().await?;
        Ok(self.held_at_target(Self::begin_on(&self.target).await?))
    }

    /// Opens a write transaction at the source database across every tenant, for one batch of
    /// [`RelocateTable::clean_from`]. Keep it short: delete a batch, commit, open the next. Fails like
    /// [`begin_target`](Self::begin_target).
    pub async fn begin_source(&self) -> Result<RelocationTx, Error> {
        self.hold().await?;
        Ok(self.held_at_source(Self::begin_on(&self.source).await?))
    }

    /// Opens the transaction the kernel copies or cleans its own tables in, on `database`.
    pub(crate) async fn begin_on(database: &Database) -> Result<crate::db::AllTenantsTx, Error> {
        crate::db::AllTenants::counted(database, RELOCATION_METRIC, &RELOCATION).begin_write().await
    }

    /// Split: the branch root node (= the new tenant's ID). Merge: the node of the receiving tenant under which
    /// the root of the merged tenant becomes a child.
    pub fn org(&self) -> OrgId {
        self.org
    }

    /// Split: `id` is a node of the branch, or the primary key of a row that goes / is copied under the general
    /// policy. Merge: always `true` (everything of the merged tenant goes).
    pub fn moved(&self, id: Uuid) -> bool {
        self.kind == RelocationKind::Merge || self.travel.moved.contains(&id)
    }

    /// Split: like [`moved`](Self::moved), only when the source tenant keeps no row of it: a row that is copied (an account
    /// with a role on both sides) did not leave. Merge: always `true`.
    pub fn leaves(&self, id: Uuid) -> bool {
        self.kind == RelocationKind::Merge || self.travel.leaving.contains(&id)
    }

    /// Split: whether what was recorded about `id` (an audit trail) goes with it: [`moved`](Self::moved), except what is copied
    /// because records of both sides use it (`Relocation::held_by`, `shared_from_above`), whose history also tells of the
    /// records and people that stay. Merge: always `true`.
    pub fn history_moved(&self, id: Uuid) -> bool {
        self.leaves(id) || (self.moved(id) && !self.travel.shared.contains(&id))
    }

    /// Split: the unit of the new tenant for a row of a unit outside the branch: its root. `None`: the unit goes.
    pub(crate) fn rehome(&self, unit: Uuid) -> Option<Uuid> {
        (self.kind == RelocationKind::Split && !self.travel.units.contains(&unit))
            .then(|| self.org.as_uuid())
    }

    /// Condition "a source tenant row whose `column` is a node of the branch" (split), or "a source tenant row"
    /// (merge). Read at the source database.
    pub(crate) fn branch_condition(&self, column: &str) -> Condition {
        let mine = Condition::all()
            .add(Expr::col(Alias::new("tenant_id")).eq(self.source_tenant.as_uuid()));
        match self.kind {
            RelocationKind::Merge => mine,
            RelocationKind::Split => mine.add(
                Expr::col(Alias::new(column)).in_subquery(
                    Query::select()
                        .column(Alias::new("descendant_id"))
                        .from(Alias::new("kernel_org_closure"))
                        .and_where(
                            Expr::col(Alias::new("tenant_id")).eq(self.source_tenant.as_uuid()),
                        )
                        .and_where(Expr::col(Alias::new("ancestor_id")).eq(self.org.as_uuid()))
                        .to_owned(),
                ),
            ),
        }
    }
}

#[async_trait::async_trait]
impl crate::tenancy::moves::Holder for RelocationContext {
    async fn still_held(&self) -> Result<(), Error> {
        self.hold().await
    }
}
