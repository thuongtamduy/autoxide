//! Tables with one row per tenant on a merge ([`TablePolicy::OnePerTenant`](super::TablePolicy::OnePerTenant)): whether
//! the receiving tenant has its own row, and folding the merged tenant's row into it exactly once ([`CombineRow`]).
//!
//! The copy step can run again after its transaction at the target committed (the process died before the run's state
//! was saved, or a `Custom` table failed after it). Copied rows are then skipped by their keys; a row folded into
//! another leaves no key to recognise. So the transaction also writes a mark (`kernel_relocation_merges`), and a copy
//! step that finds it asks no module again.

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
/// which is handed back. The inner result: the rows folded per table (the same when a resumed run finds them already
/// folded), or the refusal of a module (the caller rolls back and ends the run).
pub(super) async fn combine_rows(
    run: Uuid,
    tables: &TenantTables,
    resolved: &[Resolved],
    context: &RelocationContext,
    target: AllTenantsTx,
) -> Result<(AllTenantsTx, Result<Vec<CopiedTable>, Error>), Error> {
    let mut combined = Vec::new();
    let mut hooks = Vec::new();
    for table in resolved {
        let Treatment::Combine(hook) = &table.treatment else { continue };
        let rows = tables
            .count_matching(context.source(), &table.table, tenant_is(context.source_tenant()))
            .await
            .map_err(transfer)?;
        combined.push(CopiedTable::new(table.table.clone(), rows));
        if rows > 0 {
            hooks.push(hook);
        }
    }
    if hooks.is_empty() || !mark(&target, context, run).await? {
        return Ok((target, Ok(combined)));
    }
    let merged = TenantDb::on(context.source(), context.source_tenant()).read_latest();
    // Module chỉ thấy khách của nó: cùng transaction, handle lọc theo khách nhận thay cho handle mọi khách.
    let receiving = Tx {
        transaction: target.transaction,
        access: InTenant(context.target_tenant().as_uuid(), false),
    };
    let mut refusal = None;
    for hook in hooks {
        match hook.combine(&merged, &receiving).await {
            Ok(()) => {}
            // Lỗi không có mã riêng (database…): lượt dừng ở bước này, chạy lại được (transaction bỏ, dấu cũng bỏ).
            Err(error) if error.is_unexplained() => return Err(error),
            Err(error) => {
                refusal = Some(error);
                break;
            }
        }
    }
    let target = Tx { transaction: receiving.transaction, access: EveryTenant };
    Ok((target, refusal.map_or(Ok(combined), Err)))
}

/// Writes the mark of merge `run`; `false` when it is already there (its rows are folded and committed).
async fn mark(
    target: &AllTenantsTx,
    context: &RelocationContext,
    run: Uuid,
) -> Result<bool, Error> {
    let receiving = context.target_tenant().as_uuid();
    let found = Query::select()
        .column(Alias::new("relocation_id"))
        .from(Alias::new(MERGES))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(receiving))
        .and_where(Expr::col(Alias::new("relocation_id")).eq(run))
        .to_owned();
    if target.transaction.query_one(&found).await?.is_some() {
        return Ok(false);
    }
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(MERGES))
        .columns(["tenant_id", "relocation_id", "created_at"].map(Alias::new))
        .values([receiving.into(), run.into(), Timestamp::now().into()])
        .map_err(|error| Error::internal(format!("relocation merge mark: {error}")))?;
    target.transaction.execute(&insert).await?;
    Ok(true)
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
