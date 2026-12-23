//! What a module declares about its tables for a split / merge of tenants: [`Relocation`] and the policy of each table.

use std::sync::Arc;

use super::custom::RelocateTable;
use super::remap::{self, MergeRemap};
use crate::db::{TenantLatest, TenantTx};
use crate::error::Error;

/// What a split does with rows that belong to the whole tenant rather than to one unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnSplit {
    /// Stays with the source tenant; the new tenant has none.
    Stay,
    /// Copied to the new tenant while the source tenant keeps it (shared configuration: roles…).
    Copy,
}

/// What a merge does with the rows of a [`TablePolicy::TenantWide`] table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnMerge {
    /// Moves to the receiving tenant (a row whose primary key already exists at the receiving tenant, the copy
    /// made at split time, is skipped: it is the same row).
    Import,
    /// Not moved: stays with the merged tenant (subscriptions, sessions, counters…).
    Skip,
}

/// How a tenant-level table travels on a split / merge.
#[derive(Clone)]
#[non_exhaustive]
pub enum TablePolicy {
    /// A row whose node `column` belongs to the split branch goes with the branch; `NULL` or a node outside the branch stays.
    ByOrg { column: &'static str },
    /// A table that mirrors the organization tree (one row per node, `id` is the node ID, `parent` is the
    /// parent node): like `ByOrg` on `id`, and the parent node of the branch root becomes `NULL` on a split and
    /// becomes the receiving node on a merge.
    OrgTree { id: &'static str, parent: &'static str },
    /// A row follows its parent row in `parent_table` (`column` points to `parent_column`): when the parent
    /// goes, the child goes; when the parent is copied, the child is copied.
    FollowParent { parent_table: &'static str, column: &'static str, parent_column: &'static str },
    /// A row that a row of `by_table` (moved or copied) points to through `by_column` → `column`: it is COPIED
    /// to the new tenant while the source tenant keeps it (e.g. the account of a person with a role at a node
    /// in the branch).
    Referenced { by_table: &'static str, by_column: &'static str, column: &'static str },
    /// Whole tenant, not by node.
    TenantWide { on_split: OnSplit, on_merge: OnMerge },
    /// At most one row per tenant, kept by a unique key of `tenant_id` alone. On a merge the row moves when the
    /// receiving tenant has none; when both have one, `combine` folds the merged tenant's row into the receiving
    /// tenant's, or (`None`) the receiving tenant's row stays and the merged tenant's is dropped with the rows that
    /// follow it.
    OnePerTenant { on_split: OnSplit, combine: Option<Arc<dyn CombineRow>> },
    /// A queue (outbox, job): the tenant's due part must finish running before copying; not copied. In a queue
    /// of a turned-off module only its retention jobs run; its other pending work is marked failed instead.
    MustBeEmpty,
    /// A table handled at the same time by table `by` of the same module (e.g. the head of the audit hash chain).
    HandledBy { by: &'static str },
    /// The module handles it itself (audit, organization tree, number sequences).
    Custom(Arc<dyn RelocateTable>),
}

impl TablePolicy {
    /// Policy name in the plan.
    pub fn name(&self) -> &'static str {
        match self {
            TablePolicy::ByOrg { .. } => "by_org",
            TablePolicy::OrgTree { .. } => "org_tree",
            TablePolicy::FollowParent { .. } => "follow_parent",
            TablePolicy::Referenced { .. } => "referenced",
            TablePolicy::TenantWide { .. } => "tenant_wide",
            TablePolicy::OnePerTenant { .. } => "one_per_tenant",
            TablePolicy::MustBeEmpty => "must_be_empty",
            TablePolicy::HandledBy { .. } => "handled_by",
            TablePolicy::Custom(_) => "custom",
        }
    }
}

impl std::fmt::Debug for TablePolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A column that holds a secret encrypted per tenant (`Sealer`, AAD includes the tenant): when the tenant
/// changes, the value is re-encrypted for the new tenant; otherwise the new tenant could not open it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SealedColumn {
    pub table: &'static str,
    pub column: &'static str,
    /// The purpose used when encrypting (e.g. `webhooks.endpoint_secret`).
    pub purpose: &'static str,
    /// The row-identifying column used when encrypting (usually `id`).
    pub row_column: &'static str,
    /// A boolean column: only rows where it is true hold a sealed value (`None`: every row).
    pub when: Option<&'static str>,
}

/// Folds the merged tenant's row of a table with one row per tenant into the receiving tenant's row
/// ([`Relocation::one_per_tenant_combined`]): add up counters, keep the higher last number…
///
/// Asked on a merge only, and only when both tenants had their row when the run froze them. Neither tenant takes
/// writes from then on. Read the merged tenant's row through `merged`, change the receiving tenant's row through
/// `receiving` (never commit it: what is written commits or rolls back with every other row the merge copies). The
/// merged tenant's rows of the other tables are already in `receiving`. **What it writes is applied exactly once**: a run
/// resumed after a stop does not ask again once those writes are committed.
///
/// The rows that [`follow`](Relocation::follow) the merged tenant's row are there too and still point to it: point them to
/// the receiving tenant's row, delete duplicates. The kernel does not touch or compare any row again after this.
///
/// Any error refuses the merge: nothing is copied, the run ends as `failed` with that error and both tenants are served
/// again (use a code of the module, `Error::conflict("shop.…", …)`, when the operator can act on it). Asked for a module
/// that is turned off too: use only what the manifest gave the value, nothing built in `Module::start`.
///
/// ```
/// use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantLatest, TenantTx};
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::tenancy::CombineRow;
///
/// #[derive(Record)]
/// #[record(table = "kernel_doc_totals", scope = tenant)]
/// struct Totals {
///     #[record(primary_key)]
///     tenant_id: TenantKey,
///     published: i64,
/// }
///
/// struct AddTotals;
///
/// #[autoxide_kernel::async_trait]
/// impl CombineRow for AddTotals {
///     async fn combine(&self, merged: &TenantLatest<'_>, receiving: &TenantTx) -> Result<(), Error> {
///         let Some(from) = merged.find::<Totals>().one().await? else { return Ok(()) };
///         let Some(into) = receiving.find::<Totals>().one().await? else { return Ok(()) };
///         receiving
///             .update::<Totals>()
///             .set(Totals::PUBLISHED, into.published + from.published)
///             .exec()
///             .await?;
///         Ok(())
///     }
/// }
/// ```
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait CombineRow: Send + Sync {
    async fn combine(&self, merged: &TenantLatest<'_>, receiving: &TenantTx) -> Result<(), Error>;
}

/// How each tenant-level table of a module travels when a branch is split off into a tenant of its own, and when two
/// tenants are merged ([`Manifest::relocation`](crate::module::Manifest::relocation)).
///
/// Declare **every** tenant-level table, each once. Nothing is lost silently: a run is blocked
/// (`tenancy.relocation_table_undeclared`) while a module has a table that is neither declared nor known for certain, and
/// (`tenancy.relocation_columns_invalid`, `…_parent_invalid`) while a declaration names what does not exist.
/// Tables of the control database (`Manifest::control_plane_tables`) do not travel, those with a `tenant_id` included:
/// their rows stay under the old tenant's id, without a warning.
/// Known without a declaration: the kernel's helper tables (`<module>_events`, `<module>_jobs`, `<module>_throttle`,
/// `<module>_antispam_nonces`) and a table with a UUID column `org_id` ([`by_org`](Self::by_org)).
///
/// | The table holds | Declare | Split | Merge |
/// | --- | --- | --- | --- |
/// | records of a unit (`org_id`) | [`by_org`](Self::by_org) | rows of the branch go | go |
/// | rows of a parent row, at any depth; a join table | [`follow`](Self::follow) | go (or are copied) with the parent | go |
/// | records rows of another table point to (tags, accounts) | [`referenced`](Self::referenced) | copied when a row that goes points to them | go |
/// | configuration of the whole tenant | [`copy_on_split`](Self::copy_on_split) | copied | go |
/// | data of the whole tenant | [`stay`](Self::stay) | stay | go |
/// | one row per tenant (a state, a lock row, totals) | [`one_per_tenant`](Self::one_per_tenant), [`one_per_tenant_combined`](Self::one_per_tenant_combined) | as declared | the receiving tenant's row stays, or both are combined |
/// | temporary data (tokens, sessions, caches) | [`ephemeral`](Self::ephemeral) | stay | dropped |
///
/// "Go" keeps the primary key and changes only `tenant_id`. On a merge a row whose primary key (without `tenant_id`) the
/// receiving tenant already has is skipped as the same row, the copy made by an earlier split (the plan counts them as
/// `existing`). For a key without a UUID, such as `(tenant_id, name)`, the receiving tenant's value stays and the merged
/// tenant's is dropped (warning `relocation_rows_existing`). A value the receiving tenant holds under another unique key
/// blocks the run as a conflict.
///
/// ```
/// use autoxide_kernel::module::Manifest;
/// use autoxide_kernel::tenancy::{OnSplit, Relocation};
///
/// let manifest = Manifest::new("docs", "Documents.").relocation(
///     Relocation::new()
///         .by_org(&["docs_page"])
///         .follow("docs_revision", "page_id", "docs_page")
///         .follow("docs_comment", "revision_id", "docs_revision")
///         .follow("docs_page_tag", "page_id", "docs_page")
///         .referenced("docs_tag", "docs_page_tag", "tag_id")
///         .one_per_tenant(&["docs_state"], OnSplit::Stay)
///         .ephemeral(&["docs_draft_lock"]),
/// );
/// ```
///
/// Test it with `autoxide_testkit::relocation_violations`, `TestApp::split_tenant` and `TestApp::merge_tenant`.
#[derive(Debug, Clone, Default)]
pub struct Relocation {
    tables: Vec<(&'static str, TablePolicy)>,
    sealed: Vec<SealedColumn>,
    access: Vec<&'static str>,
    remaps: Vec<remap::RemapDeclaration>,
}

impl Relocation {
    /// Declares nothing yet.
    pub fn new() -> Self {
        Relocation::default()
    }

    /// Table `table` follows `policy`.
    #[autoxide_macros::unstable_pub]
    pub fn table(mut self, table: &'static str, policy: TablePolicy) -> Self {
        self.tables.push((table, policy));
        self
    }

    /// Rows of one organization unit, named by the UUID column `org_id`: they go with the branch that holds the unit. A
    /// row without a unit, or of a unit outside the branch, stays.
    pub fn by_org(self, tables: &[&'static str]) -> Self {
        tables
            .iter()
            .fold(self, |this, table| this.table(table, TablePolicy::ByOrg { column: "org_id" }))
    }

    /// Rows of `table` go wherever their parent row in `parent_table` goes (`column` holds `parent_table.id`; no foreign
    /// key needed), at any depth: the parent may itself follow another table. For a join table, follow the side whose
    /// move decides. A row whose `column` is `NULL` stays on a split. The migrations must create `table` after `parent_table`.
    pub fn follow(
        self,
        table: &'static str,
        column: &'static str,
        parent_table: &'static str,
    ) -> Self {
        self.table(table, TablePolicy::FollowParent { parent_table, column, parent_column: "id" })
    }

    /// Rows of `table` that a row of `by_table` points to (`by_table.by_column` holds their `id`) are COPIED to the new
    /// tenant when that row goes; the source tenant keeps them. When several tables point to it, use
    /// [`copy_on_split`](Self::copy_on_split).
    pub fn referenced(
        self,
        table: &'static str,
        by_table: &'static str,
        by_column: &'static str,
    ) -> Self {
        self.table(table, TablePolicy::Referenced { by_table, by_column, column: "id" })
    }

    /// Whole-tenant configuration: copied to the new tenant on a split, moved on a merge.
    pub fn copy_on_split(self, tables: &[&'static str]) -> Self {
        self.tenant_wide(tables, OnSplit::Copy, OnMerge::Import)
    }

    /// Whole-tenant data stays with the source tenant on a split and moves on a merge (e.g. end users, subscribers).
    pub fn stay(self, tables: &[&'static str]) -> Self {
        self.tenant_wide(tables, OnSplit::Stay, OnMerge::Import)
    }

    /// Temporary or tenant-private data (sessions, counters, tokens, subscriptions): goes nowhere. A merge deletes it
    /// with the merged tenant.
    pub fn ephemeral(self, tables: &[&'static str]) -> Self {
        self.tenant_wide(tables, OnSplit::Stay, OnMerge::Skip)
    }

    /// Tables with **at most one row per tenant** (a state, a lock row, a policy): the unique key is `tenant_id` alone, or
    /// the run is blocked (`tenancy.relocation_not_one_per_tenant`). `on_split` says whether the new tenant starts with a
    /// copy or without a row. On a merge the merged tenant's row moves when the receiving tenant has none; when both
    /// have one the **receiving tenant's row stays** and the merged tenant's is dropped, with the rows that
    /// [`follow`](Self::follow) it (the plan warns `relocation_rows_dropped`).
    pub fn one_per_tenant(self, tables: &[&'static str], on_split: OnSplit) -> Self {
        tables.iter().fold(self, |this, table| {
            this.table(table, TablePolicy::OnePerTenant { on_split, combine: None })
        })
    }

    /// Like [`one_per_tenant`](Self::one_per_tenant), but when both tenants have a row, `combine` folds the merged
    /// tenant's into the receiving tenant's. The rows that follow it move; `combine` points them to the receiving
    /// tenant's row (with a foreign key between them the plan reports a `reference` conflict instead).
    pub fn one_per_tenant_combined(
        self,
        table: &'static str,
        on_split: OnSplit,
        combine: Arc<dyn CombineRow>,
    ) -> Self {
        self.table(table, TablePolicy::OnePerTenant { on_split, combine: Some(combine) })
    }

    fn tenant_wide(self, tables: &[&'static str], on_split: OnSplit, on_merge: OnMerge) -> Self {
        tables.iter().fold(self, |this, table| {
            this.table(table, TablePolicy::TenantWide { on_split, on_merge })
        })
    }

    /// Table `table` is handled at the same time by table `by`.
    #[autoxide_macros::unstable_pub]
    pub fn handled_by(self, table: &'static str, by: &'static str) -> Self {
        self.table(table, TablePolicy::HandledBy { by })
    }

    /// The organization unit of the rows of `tables` decides what someone may do (a membership, the fence of an API
    /// key, an invitation, a delegation, a rule acting on a branch) rather than labelling data. Re-attaching such a
    /// row to another unit would grant access, so `autoxide tenant stray-units` never lists or re-attaches them: fix
    /// them through the module's own API. Their split / merge policy is declared as usual.
    pub fn access_scoped(mut self, tables: &[&'static str]) -> Self {
        self.access.extend_from_slice(tables);
        self
    }

    /// On a merge, `hook` maps rows of `table` (by column `id`) of the merged tenant onto rows the receiving tenant
    /// already has, e.g. the built-in `admin` role both tenants hold under the same unique name. A mapped row is not
    /// copied, nor are the rows that follow it, and the `references` (`(table, column)` pairs of this module that point
    /// to `table.id`) are rewritten to the receiving tenant's row; see [`MergeRemap`]. A `Referenced` table on `table`
    /// is rewritten without being listed. Splits ignore it.
    #[autoxide_macros::unstable_pub]
    pub fn merge_remap(
        mut self,
        table: &'static str,
        references: &[(&'static str, &'static str)],
        hook: Arc<dyn MergeRemap>,
    ) -> Self {
        self.remaps.push(remap::RemapDeclaration { table, references: references.to_vec(), hook });
        self
    }

    pub(crate) fn merge_remaps(&self) -> &[remap::RemapDeclaration] {
        &self.remaps
    }

    /// Table `table` is handled by the module itself.
    #[autoxide_macros::unstable_pub]
    pub fn custom(self, table: &'static str, handler: Arc<dyn RelocateTable>) -> Self {
        self.table(table, TablePolicy::Custom(handler))
    }

    /// Column `table.column` holds a secret encrypted per tenant with `purpose`, rows identified by
    /// `row_column`. Also what `autoxide secrets reseal` encrypts again after a root key rotation: declare every
    /// sealed column, even of a table that stays on split / merge.
    pub fn sealed(
        mut self,
        table: &'static str,
        column: &'static str,
        purpose: &'static str,
        row_column: &'static str,
    ) -> Self {
        self.sealed.push(SealedColumn { table, column, purpose, row_column, when: None });
        self
    }

    /// Like [`sealed`](Self::sealed), for a column that holds a sealed value only where the boolean column `when`
    /// is true (plain values elsewhere).
    pub fn sealed_when(
        mut self,
        table: &'static str,
        column: &'static str,
        purpose: &'static str,
        row_column: &'static str,
        when: &'static str,
    ) -> Self {
        self.sealed.push(SealedColumn { table, column, purpose, row_column, when: Some(when) });
        self
    }

    /// The declared tables.
    pub(crate) fn tables(&self) -> &[(&'static str, TablePolicy)] {
        &self.tables
    }

    /// The declared secret columns.
    pub(crate) fn sealed_columns(&self) -> &[SealedColumn] {
        &self.sealed
    }

    /// Tables whose organization unit decides what someone may do (memberships, API key fences, invitations,
    /// delegations, rules that act on a branch), declared with [`access_scoped`](Self::access_scoped).
    pub(crate) fn access_tables(&self) -> &[&'static str] {
        &self.access
    }
}
