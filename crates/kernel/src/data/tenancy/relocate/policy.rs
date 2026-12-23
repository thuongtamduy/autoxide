//! From the policies of every module to the concrete work for each table in a split / merge run: the SQL
//! condition that picks the rows that go (read at the source database), whether they move or are only copied,
//! which tables wait to be empty, and which tables the module handles itself.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};

use super::{
    CombineRow, OnMerge, OnSplit, RelocateTable, Relocation, RelocationKind, SealedColumn,
    TablePolicy,
};
use crate::db::{AllTenantsTx, EveryTenant, InTenant, TenantTx, Tx};
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};
use crate::transfer::{TableKind, TenantTables, tenant_is};

/// Rows move (copied then deleted at the source) or are only copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Move,
    Copy,
}

/// The work for one table.
#[derive(Clone)]
pub(crate) enum Treatment {
    /// Rows satisfying `condition` (at the source) are copied to the target; with `Move`, they are then deleted at the source.
    Select {
        mode: Mode,
        condition: Condition,
    },
    /// Change nothing.
    Leave,
    /// A queue: the tenant's due part must finish running before copying.
    Drain,
    /// A table handled by another table of the module.
    Handled,
    /// Merge: the receiving tenant has its own row of a one-row-per-tenant table, which stays; the merged tenant's row
    /// is not copied. The clean step deletes it, unless the law retains the table.
    Drop,
    /// Merge: both tenants have their row of a one-row-per-tenant table; the module folds one into the other
    /// (`combine.rs`).
    Combine(Arc<dyn CombineRow>),
    Custom(Arc<dyn RelocateTable>),
}

/// The work for one table, with its original policy.
#[derive(Clone)]
pub(crate) struct Resolved {
    pub(crate) table: String,
    pub(crate) policy: &'static str,
    pub(crate) treatment: Treatment,
    /// No module declares this table: the policy comes from its shape.
    pub(crate) inferred: bool,
    /// One row per tenant ([`TablePolicy::OnePerTenant`]) and the receiving tenant of a merge has its own.
    pub(crate) occupied: bool,
    /// Merge: the rows (at the source) left out because they follow, at any depth, a row the receiving tenant's own
    /// replaces ([`Treatment::Drop`]).
    pub(crate) dropped: Option<Condition>,
    /// A table mirroring the organization tree: (node ID column, parent node column).
    pub(crate) org_tree: Option<(&'static str, &'static str)>,
}

/// The policies of every module, by table.
#[derive(Clone, Default)]
pub(crate) struct Policies {
    pub(super) tables: HashMap<&'static str, TablePolicy>,
    /// Merge remaps ([`Relocation::merge_remap`]).
    pub(super) remaps: Vec<super::remap::RemapDeclaration>,
    pub(super) sealed: Vec<SealedColumn>,
    switch_hooks: Vec<std::sync::Arc<dyn super::SwitchHook>>,
    /// Checks of the whole run ([`super::RelocationCheck`]): contributed in `start`, or registered by turned-off
    /// modules in `dormant`.
    checks: Vec<std::sync::Arc<dyn super::RelocationCheck>>,
    /// Tables whose unit decides access ([`Relocation::access_scoped`]): never re-attached in bulk.
    access: HashSet<&'static str>,
    /// Job queues and outboxes of turned-off modules (dormant mode), with the job kinds that still run there (their
    /// retention jobs): the drain step counts only those (see [`pending`](Self::pending)).
    dormant_queues: HashMap<String, Vec<&'static str>>,
    /// Change tables of offline sync (`<module>_changes` of the modules that declare `sync_resources`): a split /
    /// merge writes a reset mark into them (`crate::sync::relocation`).
    sync_tables: HashSet<String>,
}

impl Policies {
    /// Collects the policies of the modules; a table must belong to that module and must not be declared twice.
    pub(crate) fn collect(declared: Vec<(&'static str, Relocation)>) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let mut policies = Policies::default();
        for (module, relocation) in declared {
            for (table, policy) in relocation.tables() {
                if !table.starts_with(&format!("{module}_")) {
                    problems.push(format!(
                        "module `{module}` declares a relocation policy for `{table}`, which is \
                         not one of its tables (`{module}_…`)"
                    ));
                } else if policies.tables.insert(table, policy.clone()).is_some() {
                    problems.push(format!("table `{table}` has two relocation policies"));
                }
            }
            for table in relocation.access_tables() {
                if !table.starts_with(&format!("{module}_")) {
                    problems.push(format!(
                        "module `{module}` declares `{table}` access-scoped, which is not one of its tables \
                         (`{module}_…`)"
                    ));
                }
                policies.access.insert(table);
            }
            for remap in relocation.merge_remaps() {
                let tables = std::iter::once(remap.table)
                    .chain(remap.references.iter().map(|(table, _)| *table));
                for table in tables.filter(|table| !table.starts_with(&format!("{module}_"))) {
                    problems.push(format!(
                        "module `{module}` declares a merge remap over `{table}`, which is not one of its tables \
                         (`{module}_…`)"
                    ));
                }
                // Cột `follow` của bảng con vừa là tham chiếu viết lại: dòng con bị bỏ cùng dòng được ánh xạ thay vì
                // được viết lại (thành viên mất role mà kế hoạch không báo). Hai khai báo mâu thuẫn, từ chối.
                for (table, column) in &remap.references {
                    if let Some(TablePolicy::FollowParent { column: follows, .. }) =
                        policies.tables.get(table)
                        && follows == column
                    {
                        problems.push(format!(
                            "module `{module}` lists `{table}.{column}` as a reference of the merge remap of `{}`, \
                             but `{table}` follows its parent by that column: a following row is dropped with its \
                             parent, not rewritten",
                            remap.table
                        ));
                    }
                }
                // Một cột chỉ trỏ một bảng có ánh xạ: hai ánh xạ viết lại cùng cột thì một bên bị bỏ im lặng.
                for (table, column) in &remap.references {
                    let other = policies.remaps.iter().find(|other| {
                        other.table != remap.table && other.references.contains(&(*table, *column))
                    });
                    if let Some(other) = other {
                        problems.push(format!(
                            "`{table}.{column}` is a reference of the merge remaps of both `{}` and `{}`",
                            other.table, remap.table
                        ));
                    }
                }
                if policies.remaps.iter().any(|other| other.table == remap.table) {
                    problems.push(format!("table `{}` has two merge remaps", remap.table));
                }
                policies.remaps.push(remap.clone());
            }
            for sealed in relocation.sealed_columns() {
                if !sealed.table.starts_with(&format!("{module}_")) {
                    problems.push(format!(
                        "module `{module}` declares a sealed column of `{}`, which is not one of \
                         its tables",
                        sealed.table
                    ));
                }
                policies.sealed.push(*sealed);
            }
        }
        problems.extend(policies.remap_column_problems());
        problems.extend(policies.one_row_problems());
        if problems.is_empty() { Ok(policies) } else { Err(problems) }
    }

    /// Adds the switch-step hooks modules contributed in `start` (`contribute::<dyn SwitchHook>`), in module
    /// registration order; a dormant module does not start, so it contributes none.
    pub(crate) fn add_switch_hooks(&mut self, hooks: Vec<std::sync::Arc<dyn super::SwitchHook>>) {
        self.switch_hooks.extend(hooks);
    }

    /// Adds run checks: those modules contributed in `start` (`contribute::<dyn RelocationCheck>`), in module
    /// registration order, then those turned-off modules registered in `dormant` (`DormantContext::relocation_check`).
    pub(crate) fn add_checks(&mut self, checks: Vec<std::sync::Arc<dyn super::RelocationCheck>>) {
        self.checks.extend(checks);
    }

    /// The run checks, in registration order.
    pub(super) fn checks(&self) -> &[std::sync::Arc<dyn super::RelocationCheck>] {
        &self.checks
    }

    /// Whether a module's run check applies to runs of `kind`.
    pub(crate) fn has_checks(&self, kind: super::RelocationKind) -> bool {
        self.checks.iter().any(|check| check.applies(kind))
    }

    /// Why run `context` cannot go, from every module's check, in registration order.
    pub(crate) async fn refusals(
        &self,
        context: &super::RelocationContext,
    ) -> Result<Vec<Error>, Error> {
        let mut refusals = Vec::new();
        for check in self.checks.iter().filter(|check| check.applies(context.kind())) {
            refusals.extend(check.refusals(context).await?);
        }
        Ok(refusals)
    }

    /// What the modules tell the operator about split `context`, in registration order.
    pub(crate) async fn split_warnings(
        &self,
        context: &super::RelocationContext,
    ) -> Result<Vec<super::RelocationWarning>, Error> {
        let mut warnings = Vec::new();
        for check in self.checks.iter().filter(|_| context.kind() == RelocationKind::Split) {
            warnings.extend(check.split_warnings(context).await?);
        }
        Ok(warnings)
    }

    /// Asks the modules for the rows a split does not bring by itself ([`super::RelocationCheck::complete_split`]), in the
    /// copy transaction `target`, which is handed back. An error drops it: nothing is written.
    pub(super) async fn complete_split(
        &self,
        context: &super::RelocationContext,
        target: AllTenantsTx,
    ) -> Result<AllTenantsTx, Error> {
        let created = within(target, context.target_tenant());
        for check in &self.checks {
            check.complete_split(context, &created).await?;
        }
        Ok(Tx { transaction: created.transaction, access: EveryTenant })
    }

    /// Asks the modules what must stay at the source tenant of a split ([`super::RelocationCheck::keep_on_split`]), in the
    /// clean transaction `source`, which is handed back.
    pub(super) async fn keep_on_split(
        &self,
        context: &super::RelocationContext,
        source: AllTenantsTx,
    ) -> Result<AllTenantsTx, Error> {
        let kept = within(source, context.source_tenant());
        for check in &self.checks {
            check.keep_on_split(context, &kept).await?;
        }
        Ok(Tx { transaction: kept.transaction, access: EveryTenant })
    }

    /// Declares the change tables of offline sync (`<module>_changes`).
    pub(crate) fn add_sync_tables(&mut self, tables: impl IntoIterator<Item = String>) {
        self.sync_tables.extend(tables);
    }

    /// Whether `table` is the change table of offline sync of a module.
    pub(crate) fn is_sync_table(&self, table: &str) -> bool {
        self.sync_tables.contains(table)
    }

    /// Declares turned-off module `module` (dormant mode): of its job queue, only the job kinds in `kinds` (its
    /// retention jobs) still run, and nobody delivers its outbox. Waiting for the rest would never end, so the drain
    /// step leaves those rows where they are.
    pub(crate) fn add_dormant(&mut self, module: &str, kinds: Vec<&'static str>) {
        self.dormant_queues.insert(crate::job::table_name(module), kinds);
        self.dormant_queues.insert(crate::event::table_name(module), Vec::new());
    }

    /// The rows of tenant `tenant` the drain step waits for in queue `table` of kind `kind`: jobs still to run and
    /// events still to deliver. In a queue of a turned-off module, only its retention jobs (the only work that runs
    /// there); its other jobs and its events stay at the source, untouched, until the module is turned on again.
    pub(crate) fn pending(&self, table: &str, kind: TableKind, tenant: TenantId) -> Condition {
        let condition = super::plan::pending(kind, tenant);
        match self.dormant_queues.get(table) {
            None => condition,
            Some(kinds) if kind == TableKind::Jobs && !kinds.is_empty() => {
                condition.add(Expr::col(Alias::new("kind")).is_in(kinds.iter().copied()))
            }
            // Không job nào ở đó chạy: điều kiện mâu thuẫn với `pending` (đã xong / đã giao), không dòng nào khớp.
            Some(_) => condition.add(
                Expr::col(Alias::new(match kind {
                    TableKind::Jobs => "completed_at",
                    _ => "delivered_at",
                }))
                .is_not_null(),
            ),
        }
    }

    /// The rows of tenant `tenant` in queue `table` (of kind `kind`) of a turned-off module that will never run
    /// there: its jobs other than its retention jobs, and its undelivered events. `None`: not a queue of a
    /// turned-off module. A split or merge marks them failed (dead-letter queue, with the reason) instead of leaving
    /// them to run later under a tenant that no longer holds their data.
    pub(crate) fn left_behind(
        &self,
        table: &str,
        kind: TableKind,
        tenant: TenantId,
    ) -> Option<Condition> {
        let kinds = self.dormant_queues.get(table)?;
        // Dòng đang có người giữ (bản máy chủ khác còn bật module, lúc đổi cấu hình): để nó chạy xong.
        let free = Condition::any()
            .add(Expr::col(Alias::new("claimed_until")).is_null())
            .add(Expr::col(Alias::new("claimed_until")).lte(crate::time::Timestamp::now()));
        let condition =
            tenant_is(tenant).add(Expr::col(Alias::new("failed_at")).is_null()).add(free);
        Some(match kind {
            TableKind::Jobs if kinds.is_empty() => {
                condition.add(Expr::col(Alias::new("completed_at")).is_null())
            }
            TableKind::Jobs => condition
                .add(Expr::col(Alias::new("completed_at")).is_null())
                .add(Expr::col(Alias::new("kind")).is_not_in(kinds.iter().copied())),
            _ => condition.add(Expr::col(Alias::new("delivered_at")).is_null()),
        })
    }

    /// The rows of tenant `tenant` in a queue that run `note` marked failed (see [`left_behind_note`]): a run that
    /// fails at the freeze step gives them back, so work it marked before a crash and a later refusal is not lost.
    /// Every queue, not only those of modules turned off now: the module may have been turned on since the mark.
    pub(crate) fn marked_by(tenant: TenantId, note: &str) -> Condition {
        tenant_is(tenant)
            .add(Expr::col(Alias::new("failed_at")).is_not_null())
            .add(Expr::col(Alias::new("last_error")).eq(note))
    }

    /// Switch-step hooks, every module.
    pub(crate) fn switch_hooks(&self) -> &[std::sync::Arc<dyn super::SwitchHook>] {
        &self.switch_hooks
    }

    /// Every declared secret column, every module.
    pub(crate) fn sealed_columns(&self) -> &[SealedColumn] {
        &self.sealed
    }

    /// Secret columns of `table`.
    pub(crate) fn sealed(&self, table: &str) -> Vec<SealedColumn> {
        self.sealed.iter().filter(|sealed| sealed.table == table).copied().collect()
    }

    /// The UUID column naming the organization unit of the rows of `table`: the column of a
    /// [`TablePolicy::ByOrg`] policy, else `org_id` when the table has one; `None` for a queue, a table
    /// mirroring the tree itself, a table whose unit decides access ([`Relocation::access_scoped`]), or a table
    /// with no unit.
    pub(crate) fn unit_column(&self, tables: &TenantTables, table: &str) -> Option<&'static str> {
        // Bảng mà đơn vị quyết định quyền (membership, rào của API key…): gắn lại về nút khác là cấp quyền — không xét.
        if tables.kind(table) != TableKind::Data || self.access.contains(table) {
            return None;
        }
        let column = match self.policy(tables, table).0 {
            TablePolicy::ByOrg { column } => column,
            TablePolicy::OrgTree { .. } => return None,
            _ => "org_id",
        };
        tables.is_uuid_column(table, column).then_some(column)
    }

    /// Policy of `table`: declared, or inferred from its shape (whether for certain: [`known`](Self::known)).
    fn policy(&self, tables: &TenantTables, table: &str) -> (TablePolicy, bool) {
        if let Some(policy) = self.tables.get(table) {
            return (policy.clone(), false);
        }
        let inferred = if tables.kind(table) != TableKind::Data {
            TablePolicy::MustBeEmpty
        } else if is_temporary_helper(table) {
            TablePolicy::TenantWide { on_split: OnSplit::Stay, on_merge: OnMerge::Skip }
        } else if tables.is_uuid_column(table, "org_id") {
            TablePolicy::ByOrg { column: "org_id" }
        } else {
            // Không chắc: chỉ để kế hoạch liệt kê bảng; lượt bị chặn (`declared.rs`), không dòng nào đi theo cách này.
            TablePolicy::TenantWide { on_split: OnSplit::Stay, on_merge: OnMerge::Import }
        };
        (inferred, true)
    }

    /// Whether the kernel knows for certain how `table` travels: a module declares it, it is a queue or another helper
    /// table of the kernel, or its rows name their organization unit.
    pub(super) fn known(&self, tables: &TenantTables, table: &str) -> bool {
        self.tables.contains_key(table)
            || tables.kind(table) != TableKind::Data
            || is_temporary_helper(table)
            || tables.is_uuid_column(table, "org_id")
    }

    /// The tables declared to hold one row per tenant.
    pub(super) fn one_per_tenant(&self) -> impl Iterator<Item = &'static str> {
        self.tables
            .iter()
            .filter(|(_, policy)| matches!(policy, TablePolicy::OnePerTenant { .. }))
            .map(|(table, _)| *table)
    }

    // Bảng một dòng mỗi khách không đi cùng `merge_remap`: dòng đó có thể ở lại hay được gộp chứ không chép, tham chiếu
    // trong nó không được viết lại.
    fn one_row_problems(&self) -> Vec<String> {
        let one =
            |table: &str| matches!(self.tables.get(table), Some(TablePolicy::OnePerTenant { .. }));
        let mut problems = Vec::new();
        for remap in &self.remaps {
            let tables = std::iter::once(remap.table)
                .chain(remap.references.iter().map(|(table, _)| *table));
            for table in tables.filter(|table| one(table)) {
                problems.push(format!(
                    "the merge remap of `{}` covers `{table}`, a table with one row per tenant: a merge may keep or \
                     combine that row instead of copying it",
                    remap.table
                ));
            }
        }
        problems
    }

    /// The work for every tenant-level table in `tables` (in table creation order) for run `kind` from tenant
    /// `source`; `org` is the branch root on a split. `occupied`: on a merge, the one-row-per-tenant tables where the
    /// receiving tenant has its own row.
    pub(crate) fn resolve(
        &self,
        tables: &TenantTables,
        kind: RelocationKind,
        source: TenantId,
        org: OrgId,
        occupied: &BTreeSet<String>,
    ) -> Result<Vec<Resolved>, Error> {
        let mut resolver = Resolver {
            policies: self,
            tables,
            kind,
            source,
            org,
            occupied,
            dropped: HashMap::new(),
            done: HashMap::new(),
            visiting: HashSet::new(),
        };
        let mut resolved = Vec::new();
        let order: HashMap<&str, usize> =
            tables.names().into_iter().enumerate().map(|(index, name)| (name, index)).collect();
        for name in tables.names() {
            let (policy, inferred) = self.policy(tables, name);
            // Dọn xoá theo thứ tự ngược thứ tự tạo bảng: bảng con phải được tạo sau bảng cha nó
            // theo, không thì điều kiện của con không còn thấy dòng cha khi tới lượt xoá.
            if let TablePolicy::FollowParent { parent_table, .. } = &policy
                && order.get(parent_table).is_some_and(|parent| *parent > order[name])
            {
                return Err(Error::internal(format!(
                    "table `{name}` follows `{parent_table}`, which is created after it"
                )));
            }
            let treatment = resolver.treatment(name)?;
            let org_tree = match &policy {
                TablePolicy::OrgTree { id, parent } => Some((*id, *parent)),
                _ => None,
            };
            resolved.push(Resolved {
                table: name.to_owned(),
                policy: policy.name(),
                treatment,
                inferred,
                occupied: matches!(policy, TablePolicy::OnePerTenant { .. })
                    && kind == RelocationKind::Merge
                    && occupied.contains(name),
                dropped: resolver.dropped.get(name).cloned(),
                org_tree,
            });
        }
        Ok(resolved)
    }
}

// Module chỉ thấy khách của nó: cùng transaction, handle lọc theo khách đó thay cho handle mọi khách.
fn within(all: AllTenantsTx, tenant: TenantId) -> TenantTx {
    Tx { transaction: all.transaction, access: InTenant(tenant.as_uuid(), false) }
}

struct Resolver<'a> {
    policies: &'a Policies,
    tables: &'a TenantTables,
    kind: RelocationKind,
    source: TenantId,
    org: OrgId,
    occupied: &'a BTreeSet<String>,
    /// By table of a merge, the rows not copied because the receiving tenant's row replaces them or their parent.
    dropped: HashMap<String, Condition>,
    done: HashMap<String, Treatment>,
    visiting: HashSet<String>,
}

impl Resolver<'_> {
    /// Rows of the source tenant whose `column` is a node of the branch.
    fn in_branch(&self, column: &str) -> Condition {
        tenant_is(self.source).add(
            Expr::col(Alias::new(column)).in_subquery(
                Query::select()
                    .column(Alias::new("descendant_id"))
                    .from(Alias::new("kernel_org_closure"))
                    .and_where(Expr::col(Alias::new("tenant_id")).eq(self.source.as_uuid()))
                    .and_where(Expr::col(Alias::new("ancestor_id")).eq(self.org.as_uuid()))
                    .to_owned(),
            ),
        )
    }

    fn treatment(&mut self, table: &str) -> Result<Treatment, Error> {
        if let Some(found) = self.done.get(table) {
            return Ok(found.clone());
        }
        if !self.tables.contains(table) {
            return Err(Error::internal(format!(
                "a relocation policy refers to table `{table}`, which is not a tenant-level table \
                 of the installed modules"
            )));
        }
        if !self.visiting.insert(table.to_owned()) {
            return Err(Error::internal(format!(
                "the relocation policies of `{table}` refer to each other in a loop"
            )));
        }
        let (policy, _) = self.policies.policy(self.tables, table);
        let source = self.source;
        let all = move || Treatment::Select { mode: Mode::Move, condition: tenant_is(source) };
        let merge = self.kind == RelocationKind::Merge;
        let treatment = match policy {
            TablePolicy::MustBeEmpty => Treatment::Drain,
            TablePolicy::HandledBy { .. } => Treatment::Handled,
            TablePolicy::Custom(handler) => Treatment::Custom(handler),
            TablePolicy::OnePerTenant { combine, .. } if merge => match combine {
                _ if !self.occupied.contains(table) => all(),
                Some(hook) => Treatment::Combine(hook),
                None => {
                    self.dropped.insert(table.to_owned(), tenant_is(self.source));
                    Treatment::Drop
                }
            },
            TablePolicy::TenantWide { on_merge: OnMerge::Skip, .. } if merge => Treatment::Leave,
            TablePolicy::TenantWide { .. } if merge => all(),
            TablePolicy::TenantWide { on_split, .. }
            | TablePolicy::OnePerTenant { on_split, .. } => match on_split {
                OnSplit::Stay => Treatment::Leave,
                OnSplit::Copy => {
                    Treatment::Select { mode: Mode::Copy, condition: tenant_is(self.source) }
                }
            },
            TablePolicy::ByOrg { .. } | TablePolicy::OrgTree { .. } if merge => all(),
            TablePolicy::ByOrg { column } | TablePolicy::OrgTree { id: column, .. } => {
                Treatment::Select { mode: Mode::Move, condition: self.in_branch(column) }
            }
            TablePolicy::FollowParent { parent_table, column, parent_column } => {
                match self.treatment(parent_table)? {
                    // Dòng cha bị bỏ (khách nhận giữ dòng của mình): dòng đi theo nó cũng bỏ, không mồ côi ở khách
                    // nhận; dòng không trỏ cha nào (hay trỏ cha khác) vẫn sang.
                    Treatment::Select { .. } | Treatment::Drop
                        if self.dropped.contains_key(parent_table) =>
                    {
                        let gone = self.dropped[parent_table].clone();
                        let named = Expr::col(Alias::new(parent_column)).is_not_null();
                        let follows = follow(
                            self.source,
                            column,
                            parent_table,
                            parent_column,
                            gone.add(named),
                        )
                        .add(Expr::col(Alias::new(column)).is_not_null());
                        self.dropped.insert(table.to_owned(), follows.clone());
                        Treatment::Select {
                            mode: Mode::Move,
                            condition: tenant_is(self.source).add(follows.not()),
                        }
                    }
                    Treatment::Select { mode, condition } => Treatment::Select {
                        mode,
                        condition: if merge {
                            tenant_is(self.source)
                        } else {
                            follow(self.source, column, parent_table, parent_column, condition)
                        },
                    },
                    Treatment::Leave => Treatment::Leave,
                    // Dòng cha được module gộp vào dòng của khách nhận: dòng con sang theo, module trỏ chúng lại.
                    Treatment::Combine(_) => all(),
                    _ => {
                        return Err(Error::internal(format!(
                            "table `{table}` follows `{parent_table}`, whose rows are not chosen \
                             by a plain policy"
                        )));
                    }
                }
            }
            TablePolicy::Referenced { by_table, by_column, column } => {
                match self.treatment(by_table)? {
                    // Dòng được trỏ tới là dữ liệu riêng: bảng trỏ tới nó bị bỏ hay được gộp thì nó vẫn sang.
                    Treatment::Select { .. } | Treatment::Drop | Treatment::Combine(_) if merge => {
                        all()
                    }
                    Treatment::Select { condition, .. } => Treatment::Select {
                        mode: Mode::Copy,
                        condition: follow(self.source, column, by_table, by_column, condition),
                    },
                    Treatment::Leave => Treatment::Leave,
                    _ => {
                        return Err(Error::internal(format!(
                            "table `{table}` is referenced by `{by_table}`, whose rows are not \
                             chosen by a plain policy"
                        )));
                    }
                }
            }
        };
        self.visiting.remove(table);
        self.done.insert(table.to_owned(), treatment.clone());
        Ok(treatment)
    }
}

/// Whether `table` is a helper table the kernel creates in a module for short-lived rows
/// (`HelperTable::{Throttle, AntispamNonces}`): it stays with the source tenant. The worker finds and purges them by the
/// same names (`data::helper_rows`), so no module keeps data of its own under them.
fn is_temporary_helper(table: &str) -> bool {
    table.ends_with("_throttle") || table.ends_with("_antispam_nonces")
}

/// Rows of tenant `source` whose `column` is in `other_column` of the `other` rows that satisfy
/// `condition`.
fn follow(
    source: TenantId,
    column: &str,
    other: &str,
    other_column: &str,
    condition: Condition,
) -> Condition {
    tenant_is(source).add(
        Expr::col(Alias::new(column)).in_subquery(
            Query::select()
                .column(Alias::new(other_column))
                .from(Alias::new(other))
                .cond_where(condition)
                .to_owned(),
        ),
    )
}

/// The reason written on work of a turned-off module that split / merge run `run` left behind; it names the run, so
/// the run gives back exactly what it marked if it fails ([`Policies::marked_by`]).
pub(crate) fn left_behind_note(run: uuid::Uuid) -> String {
    format!(
        "the tenant was split or merged (run {run}) while this module was turned off; this work was left behind \
         and never ran"
    )
}
