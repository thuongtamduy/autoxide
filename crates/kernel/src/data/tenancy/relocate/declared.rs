//! Whether the modules say enough about their tables for a split / merge to lose nothing. What is missing blocks every
//! run: the plan lists it, the start is refused, and the freeze step stops the run before anything is copied.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::policy::Policies;
use super::{OnMerge, TablePolicy, TenantRelocations, errors};
use crate::database::Database;
use crate::error::Error;
use crate::transfer::{
    TableKind, TenantTables, TransferError, owner_of, primary_key, unique_indexes,
};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// Whether a unique key of `tenant_id` alone keeps `table` at one row per tenant (at most one live row does not count).
async fn holds_one_per_tenant(database: &Database, table: &str) -> Result<bool, Error> {
    let alone = |columns: &[String]| matches!(columns, [column] if column == "tenant_id");
    if alone(&primary_key(database.write(), table).await.map_err(transfer)?) {
        return Ok(true);
    }
    let indexes = unique_indexes(database.write(), table).await.map_err(transfer)?;
    Ok(indexes.iter().any(|index| !index.live_only && alone(&index.columns)))
}

/// The tables whose rows decide where the rows of a table with `policy` go.
fn leaders(policy: &TablePolicy) -> Vec<&'static str> {
    match policy {
        TablePolicy::FollowParent { parent_table, .. }
        | TablePolicy::FollowLeaving { parent_table, .. } => vec![*parent_table],
        TablePolicy::Referenced { by_table, .. } | TablePolicy::HeldBy { by_table, .. } => {
            vec![*by_table]
        }
        TablePolicy::SharedFromAbove { used_by, .. } => {
            used_by.iter().map(|(table, _)| *table).collect()
        }
        _ => Vec::new(),
    }
}

/// Whether the leaders of `table`, at any depth, come back to it.
fn leads_itself(tables: &HashMap<&'static str, TablePolicy>, table: &'static str) -> bool {
    let mut seen = HashSet::new();
    let mut next = tables.get(table).map(leaders).unwrap_or_default();
    while let Some(current) = next.pop() {
        if current == table {
            return true;
        }
        if seen.insert(current) {
            next.extend(tables.get(current).map(leaders).unwrap_or_default());
        }
    }
    false
}

impl Policies {
    /// `table.column` of every column the declarations of the installed tables name that does not exist, or that is an
    /// organization unit without being a UUID.
    fn missing_columns(&self, tables: &TenantTables) -> BTreeSet<String> {
        let mut named: Vec<(&str, &str)> = Vec::new();
        let mut missing = BTreeSet::new();
        for (table, policy) in self.tables.iter().filter(|(table, _)| tables.contains(table)) {
            match policy {
                TablePolicy::ByOrg { column } => {
                    if !tables.is_uuid_column(table, column) {
                        missing.insert(format!("{table}.{column}"));
                    }
                }
                TablePolicy::OrgTree { id, parent } => {
                    named.extend([(*table, *id), (*table, *parent)]);
                }
                TablePolicy::SharedFromAbove { column, parent, used_by, .. } => {
                    // Dòng được nhận ra bằng `id`; đơn vị phải là UUID để so với cây.
                    for column in [*column, "id"] {
                        if !tables.is_uuid_column(table, column) {
                            missing.insert(format!("{table}.{column}"));
                        }
                    }
                    named.extend(parent.map(|parent| (*table, parent)));
                    named.extend(used_by.iter().copied());
                }
                TablePolicy::ByRecord { column } => named.push((*table, *column)),
                TablePolicy::HeldBy { by_table, by_column, lent } => {
                    if !tables.is_uuid_column(table, "id") {
                        missing.insert(format!("{table}.id"));
                    }
                    named.push((*by_table, *by_column));
                    named.extend(lent.map(|lent| (*by_table, lent)));
                }
                TablePolicy::FollowParent { parent_table, column, parent_column }
                | TablePolicy::FollowLeaving { parent_table, column, parent_column } => {
                    named.extend([(*table, *column), (*parent_table, *parent_column)]);
                }
                TablePolicy::Referenced { by_table, by_column, column } => {
                    named.extend([(*table, *column), (*by_table, *by_column)]);
                }
                _ => {}
            }
        }
        for sealed in self.sealed.iter().filter(|sealed| tables.contains(sealed.table)) {
            named.extend([(sealed.table, sealed.column), (sealed.table, sealed.row_column)]);
            named.extend(sealed.when.map(|when| (sealed.table, when)));
        }
        let wrong = named.into_iter().filter(|(table, column)| !tables.has_column(table, column));
        missing.extend(wrong.map(|(table, column)| format!("{table}.{column}")));
        missing
    }

    /// Tables declared to travel with one that cannot lead them, with that one: created later (the clean step deletes in
    /// reverse creation order), travelling with them in turn, or not copied by the kernel.
    fn misled(&self, tables: &TenantTables) -> Vec<(&'static str, &'static str)> {
        let created = tables.names();
        let position = |table: &str| created.iter().position(|name| *name == table);
        let mut misled = Vec::new();
        for (table, policy) in self.tables.iter().filter(|(table, _)| tables.contains(table)) {
            // Bảng dẫn không có trong database: đã nêu ở cột thiếu.
            for first in leaders(policy).into_iter().filter(|first| tables.contains(first)) {
                let late = matches!(
                    policy,
                    TablePolicy::FollowParent { .. } | TablePolicy::FollowLeaving { .. }
                ) && position(first) > position(table);
                let handled = matches!(
                    self.tables.get(first),
                    Some(
                        TablePolicy::Custom(_)
                            | TablePolicy::HandledBy { .. }
                            | TablePolicy::MustBeEmpty
                    )
                ) || tables.kind(first) != TableKind::Data;
                if late
                    || handled
                    || leads_itself(&self.tables, table)
                    || leads_itself(&self.tables, first)
                {
                    misled.push((*table, first));
                }
            }
        }
        misled.sort_unstable();
        misled
    }

    /// Tables of `retained` (kept by law) whose rows follow, at any depth, the row of a one-row-per-tenant table that a
    /// merge drops when the receiving tenant has its own.
    fn retained_followers(&self, retained: &[&'static str]) -> Vec<(&'static str, &'static str)> {
        let mut found = Vec::new();
        for table in retained {
            let mut seen = HashSet::new();
            let mut current = *table;
            while seen.insert(current)
                && let Some(
                    TablePolicy::FollowParent { parent_table, .. }
                    | TablePolicy::FollowLeaving { parent_table, .. },
                ) = self.tables.get(current)
            {
                current = *parent_table;
                if let Some(TablePolicy::OnePerTenant { combine: None, .. }) =
                    self.tables.get(current)
                {
                    found.push((*table, current));
                }
            }
        }
        found.sort_unstable();
        found
    }
}

impl TenantRelocations {
    /// Why no run may touch `tables` of `database`: per module, the tables whose fate nobody declared and the kernel
    /// does not know for certain, and the columns a declaration names that do not exist; the tables declared to travel
    /// with one that cannot lead them; the tables declared one row per tenant that can hold more; the tables kept by law
    /// that a merge could drop. Whether the tenant has rows in them does not matter: rows can arrive until the freeze.
    pub(super) async fn declaration_refusals(
        &self,
        policies: &Policies,
        tables: &TenantTables,
        database: &Database,
    ) -> Result<Vec<Error>, Error> {
        let (modules, _) = self.setup.tenant_tables()?;
        let mut undeclared: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for table in tables.names() {
            if !policies.known(tables, table) {
                let module = owner_of(table, &modules).unwrap_or_default();
                undeclared.entry(module).or_default().push(table.to_owned());
            }
        }
        let mut refusals: Vec<Error> = undeclared
            .iter()
            .map(|(module, tables)| errors::table_undeclared(module, tables))
            .collect();
        let mut columns: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for column in policies.missing_columns(tables) {
            let module = owner_of(&column, &modules).unwrap_or_default();
            columns.entry(module).or_default().push(column);
        }
        refusals.extend(
            columns.iter().map(|(module, columns)| errors::columns_invalid(module, columns)),
        );
        let misled = policies.misled(tables);
        refusals.extend(
            misled.into_iter().map(|(table, parent)| errors::parent_invalid(table, parent)),
        );
        let kept = policies.retained_followers(&self.setup.retained()?);
        let kept = kept.into_iter().filter(|(table, _)| tables.contains(table));
        refusals.extend(kept.map(|(table, parent)| errors::retained_follower(table, parent)));
        let mut one: Vec<&str> =
            policies.one_per_tenant().filter(|table| tables.contains(table)).collect();
        one.sort_unstable();
        for table in one {
            if !holds_one_per_tenant(database, table).await? {
                refusals.push(errors::not_one_per_tenant(table));
            }
        }
        Ok(refusals)
    }

    /// Everything wrong with the split / merge declarations of the installed modules, read against `database`, as
    /// sentences: what blocks a run, and what would only show up in some runs (a declared table that does not exist, a
    /// table with one row per tenant declared as ordinary rows). For tests.
    pub async fn declaration_problems(&self, database: &Database) -> Result<Vec<String>, Error> {
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let tables = TenantTables::read(database, database, &modules, &control_plane)
            .await
            .map_err(transfer)?;
        let policies = self.setup.policies()?;
        let mut problems: Vec<String> = self
            .declaration_refusals(&policies, &tables, database)
            .await?
            .iter()
            .map(|refusal| refusal.message())
            .collect();
        // Module tắt chưa từng chạy ở đây: chưa có bảng nào, không có gì để xét.
        let installed: BTreeSet<&str> =
            tables.names().into_iter().filter_map(|table| owner_of(table, &modules)).collect();
        // Cột niêm phong khai nhầm tên bảng: secret sang khách mới mà không mở được, không lượt nào báo.
        for sealed in &policies.sealed {
            let installed =
                owner_of(sealed.table, &modules).is_some_and(|module| installed.contains(module));
            if installed && !tables.contains(sealed.table) && !control_plane.contains(&sealed.table)
            {
                problems.push(format!(
                    "`Manifest::relocation` declares a sealed column of `{}`, which is not a table of the database",
                    sealed.table
                ));
            }
        }
        for (table, policy) in &policies.tables {
            if !owner_of(table, &modules).is_some_and(|module| installed.contains(module)) {
                continue;
            }
            if !tables.contains(table) {
                problems.push(format!(
                    "`Manifest::relocation` declares `{table}`, which is not a tenant-level table of the database"
                ));
                continue;
            }
            let moves = matches!(policy, TablePolicy::TenantWide { on_merge: OnMerge::Import, .. });
            if moves && holds_one_per_tenant(database, table).await? {
                problems.push(format!(
                    "`{table}` holds one row per tenant: a merge of two tenants that both have theirs is refused. \
                     Declare it with `Relocation::one_per_tenant` (or `one_per_tenant_combined`)"
                ));
            }
        }
        // Kế hoạch chỉ báo khi khách có việc đang chờ: test nêu mọi loại chưa khai.
        for kind in policies.undeclared_jobs() {
            problems.push(format!(
                "`Manifest::relocation` does not say what happens to waiting jobs `{kind}`: a split leaves them behind and \
                 a merge drops them. Declare the kind with `Relocation::follow_jobs`, `stay_jobs` or `ephemeral_jobs`"
            ));
        }
        problems.sort();
        problems.dedup();
        Ok(problems)
    }

    /// Tenant-level data tables no module declares, those whose policy the kernel knows for certain included: the
    /// binary's tests keep this list empty, so that every table of this repository is declared on purpose.
    pub async fn uncovered_tables(&self, database: &Database) -> Result<Vec<String>, Error> {
        let (modules, control_plane) = self.setup.tenant_tables()?;
        let tables = TenantTables::read(database, database, &modules, &control_plane)
            .await
            .map_err(transfer)?;
        let policies = self.setup.policies()?;
        Ok(tables
            .names()
            .into_iter()
            .filter(|name| {
                tables.kind(name) == TableKind::Data && !policies.tables.contains_key(name)
            })
            .map(str::to_owned)
            .collect())
    }
}
