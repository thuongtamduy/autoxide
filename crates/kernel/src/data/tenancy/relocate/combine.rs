//! Tables with one row per tenant on a merge ([`TablePolicy::OnePerTenant`](super::TablePolicy::OnePerTenant)): whether
//! the receiving tenant has its own row, and folding the merged tenant's row into it exactly once ([`CombineRow`]).
//!
//! The copy step can run again after its transaction at the target committed (the process died before the run's state
//! was saved, or a `Custom` table failed after it). Copied rows are normally skipped then by their keys, but a module
//! that folds rows also changes what was copied (points child rows to the receiving tenant's row, deletes a duplicate):
//! the source's keys no longer say what the target should hold. So the transaction also writes a mark
//! (`kernel_relocation_merges`), and once the mark is there ([`folded`]) neither the kernel's copy nor the comparison
//! by key runs again; the copy compared every table inside that transaction, before asking a module.

use std::collections::BTreeSet;

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::RelocationContext;
use super::policy::{Policies, Resolved, Treatment};
use crate::database::Database;
use crate::db::{AllTenantsTx, EveryTenant, InTenant, TenantDb, Tx};
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::time::Timestamp;
use crate::transfer::{CopiedTable, TenantTables, TransferError, tenant_is};

/// The table of the marks (tenant level: the receiving tenant).
pub(crate) const MERGES: &str = "kernel_relocation_merges";

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// The one-row-per-tenant tables where tenant `receiving` has its row at `target` now.
pub(super) async fn occupied(
    policies: &Policies,
    tables: &TenantTables,
    target: &Database,
    receiving: TenantId,
) -> Result<BTreeSet<String>, Error> {
    let mut occupied = BTreeSet::new();
    for table in policies.one_per_tenant().filter(|table| tables.contains(table)) {
        let rows =
            tables.count_matching(target, table, tenant_is(receiving)).await.map_err(transfer)?;
        if rows > 0 {
            occupied.insert(table.to_owned());
        }
    }
    Ok(occupied)
}

/// The tables of a resolved merge where the receiving tenant has its own row, to keep for the later steps.
pub(super) fn occupied_in(resolved: &[Resolved]) -> BTreeSet<String> {
    resolved.iter().filter(|table| table.occupied).map(|table| table.table.clone()).collect()
}

/// Asks the modules to fold the merged tenant's rows into the receiving tenant's, in the copy transaction `target`,
/// which is handed back. The inner result: the rows folded per table, or the error of a module — any error: nothing is
/// committed yet, so the caller rolls back and ends the run, and the tenants never wait for a module to be fixed.
pub(super) async fn combine_rows(
    run: Uuid,
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    target: AllTenantsTx,
) -> Result<(AllTenantsTx, Result<Vec<CopiedTable>, Error>), Error> {
    let combined = combined_rows(tables, resolved, context).await?;
    let hooks: Vec<_> = resolved
        .iter()
        .filter(|table| combined.iter().any(|done| done.table == table.table && done.rows > 0))
        .filter_map(|table| match &table.treatment {
            Treatment::Combine(hook) => Some(hook),
            _ => None,
        })
        .collect();
    if hooks.is_empty() {
        return Ok((target, Ok(combined)));
    }
    mark(&target, context, run).await?;
    let merged = TenantDb::on(context.source(), context.source_tenant()).read_latest();
    // Module chỉ thấy khách của nó: cùng transaction, handle lọc theo khách nhận thay cho handle mọi khách.
    let receiving = Tx {
        transaction: target.transaction,
        access: InTenant(context.target_tenant().as_uuid(), false),
    };
    let mut refusal = None;
    for hook in hooks {
        if let Err(error) = hook.combine(&merged, &receiving).await {
            refusal = Some(error);
            break;
        }
    }
    // Hook nuốt một lỗi database rồi trả `Ok`: ở Postgres transaction đã hỏng và lần commit thành rollback không báo.
    // Một câu rẻ làm lộ điều đó ở đây, khi còn từ chối được.
    if refusal.is_none() {
        let alive = Query::select().expr(Expr::val(1)).to_owned();
        refusal = receiving.transaction.query_one(&alive).await.err().map(Error::from);
    }
    let target = Tx { transaction: receiving.transaction, access: EveryTenant };
    Ok((target, refusal.map_or(Ok(combined), Err)))
}

/// Rows of the merged tenant in each table a module folds.
pub(super) async fn combined_rows(
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
) -> Result<Vec<CopiedTable>, Error> {
    let mut combined = Vec::new();
    for table in resolved.iter().filter(|table| matches!(table.treatment, Treatment::Combine(_))) {
        let rows = tables
            .count_matching(context.source(), &table.table, tenant_is(context.source_tenant()))
            .await
            .map_err(transfer)?;
        combined.push(CopiedTable::new(table.table.clone(), rows));
    }
    Ok(combined)
}

/// Whether merge `run` already committed its copy with rows folded by a module.
pub(super) async fn folded(context: &RelocationContext, run: Uuid) -> Result<bool, Error> {
    if context.kind() != super::RelocationKind::Merge {
        return Ok(false);
    }
    let found = Query::select()
        .column(Alias::new("relocation_id"))
        .from(Alias::new(MERGES))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(context.target_tenant().as_uuid()))
        .and_where(Expr::col(Alias::new("relocation_id")).eq(run))
        .to_owned();
    Ok(context.target().fresh_connection().query_one(&found).await?.is_some())
}

/// Writes the mark of merge `run`. A second one of the same run (two parties at once) violates the primary key: the
/// later transaction rolls back whole.
async fn mark(target: &AllTenantsTx, context: &RelocationContext, run: Uuid) -> Result<(), Error> {
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(MERGES))
        .columns(["tenant_id", "relocation_id", "created_at"].map(Alias::new))
        .values([context.target_tenant().as_uuid().into(), run.into(), Timestamp::now().into()])
        .map_err(|error| Error::internal(format!("relocation merge mark: {error}")))?;
    target.transaction.execute(&insert).await?;
    Ok(())
}

/// Deletes the mark of the run at the end of a merge: the copy step cannot run again.
pub(super) async fn forget(context: &RelocationContext) -> Result<(), Error> {
    if context.kind() != super::RelocationKind::Merge {
        return Ok(());
    }
    let delete = Query::delete()
        .from_table(Alias::new(MERGES))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(context.target_tenant().as_uuid()))
        .and_where(Expr::col(Alias::new("relocation_id")).eq(context.id()))
        .to_owned();
    context.target().write().execute(&delete).await?;
    Ok(())
}
