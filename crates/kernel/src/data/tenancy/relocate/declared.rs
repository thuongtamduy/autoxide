//! Whether the modules say enough about their tables for a split / merge to lose nothing. What is missing blocks every
//! run: the plan lists it, the start is refused, and the freeze step stops the run before anything is copied.

use std::collections::{BTreeMap, BTreeSet};

use super::policy::Policies;
use super::{OnMerge, RelocationKind, TablePolicy, TenantRelocations, errors};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};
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

impl TenantRelocations {
    /// Why no run may touch `tables` of `database`: per module, the tables whose fate nobody declared and the kernel
    /// does not know for certain; the tables declared one row per tenant that can hold more. Whether the tenant has
    /// rows in them does not matter: rows can arrive until the freeze.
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
    /// table with one row per tenant declared as ordinary rows, policies that cannot be ordered). For tests.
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
        for (table, policy) in &policies.tables {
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
        for kind in [RelocationKind::Split, RelocationKind::Merge] {
            let nobody = TenantId::from_uuid(uuid::Uuid::nil());
            let root = OrgId::from_uuid(uuid::Uuid::nil());
            if let Err(error) = policies.resolve(&tables, kind, nobody, root, &BTreeSet::new()) {
                problems.push(crate::tenancy::moves::describe(&error));
            }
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
