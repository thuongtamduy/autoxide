//! Tables with one row per tenant on a merge ([`TablePolicy::OnePerTenant`](super::TablePolicy::OnePerTenant)): whether
//! the receiving tenant has its own row, and folding the merged tenant's row into it exactly once ([`CombineRow`]).
//!
//! The copy step can run again after its transaction at the target committed (the process died before the run's state
//! was saved, or a `Custom` table failed after it). On a merge it cannot be told from the rows what is already there: a
//! module leaves rows out ("the receiving tenant has this account too" is true of every account once they are copied),
//! and a module that folds rows changes what was copied. So the transaction also writes a mark
//! (`kernel_relocation_merges`) with the rows per table, and once the mark is there ([`committed`]) neither the kernel's
//! copy nor the comparison by key runs again; the copy compared every table inside that transaction.
//!
//! The mark also works the other way: a merge that ends before its copy committed is closed ([`close`]) with a mark that
//! has no tables, so a copy still under way cannot commit after the tenants serve again.

use std::collections::BTreeSet;

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};
use uuid::Uuid;

use super::RelocationContext;
use super::lease::Lease;
use super::policy::{Policies, Resolved, Treatment};
use crate::database::Database;
use crate::db::{AllTenantsTx, EveryTenant, InTenant, TenantDb, Tx};
use crate::error::Error;
use crate::tenancy::{TenantId, TenantTableRows};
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
async fn combined_rows(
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

/// The rows per table merge `run` copied, once its copy is committed; `None` before that, and on a split. A run that was
/// being ended ([`close`]) must not copy: `tenancy.relocation_cancelled`.
pub(super) async fn committed(
    context: &RelocationContext,
    run: Uuid,
) -> Result<Option<Vec<CopiedTable>>, Error> {
    if context.kind() != super::RelocationKind::Merge {
        return Ok(None);
    }
    let Some(mark) = marked(context.target(), context.target_tenant().as_uuid(), run).await? else {
        return Ok(None);
    };
    let tables = mark.ok_or_else(super::errors::cancelled)?;
    Ok(Some(tables.into_iter().map(|table| CopiedTable::new(table.table, table.rows)).collect()))
}

/// The mark of merge `run` at `target`: the rows it copied, or the inner `None` of a run closed before its copy.
async fn marked(
    target: &Database,
    receiving: Uuid,
    run: Uuid,
) -> Result<Option<Option<Vec<TenantTableRows>>>, Error> {
    let found = Query::select()
        .column(Alias::new("tables"))
        .from(Alias::new(MERGES))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(receiving))
        .and_where(Expr::col(Alias::new("relocation_id")).eq(run))
        .to_owned();
    let Some(row) = target.fresh_connection().query_one(&found).await? else { return Ok(None) };
    let tables: String = row.try_get("", "tables")?;
    Ok(Some(serde_json::from_str(&tables).map_err(Error::internal)?))
}

/// Closes merge `run` before it ends: its copy can never commit again (it writes the mark with the same key, last).
/// `false`: the copy is already committed, so the run can only go on. Safe to repeat.
//
// Khoá chính của dấu làm trọng tài, không phải lần đọc trước đó: một bên chạy cũ còn giữ transaction chép (mất lease mà
// chưa biết) và lần đóng này không bao giờ cùng thành công, ở cả hai database.
pub(super) async fn close(
    target: &Database,
    receiving: Uuid,
    run: Uuid,
    lease: &Lease,
) -> Result<bool, Error> {
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(MERGES))
        .columns(["tenant_id", "relocation_id", "tables", "created_at"].map(Alias::new))
        .values([receiving.into(), run.into(), "null".into(), Timestamp::now().into()])
        .map_err(|error| Error::internal(format!("relocation merge mark: {error}")))?
        .on_conflict(
            OnConflict::columns(["tenant_id", "relocation_id"].map(Alias::new))
                .do_nothing()
                .to_owned(),
        );
    let at_control = lease.at_control(target).await?;
    let transaction = target.begin_write().await?;
    if transaction.execute(&insert).await?.rows_affected() == 1 {
        lease.commit(transaction, at_control).await?;
        return Ok(true);
    }
    transaction.rollback().await?;
    Ok(matches!(marked(target, receiving, run).await?, Some(None)))
}

/// Writes the mark of merge `run`, with the rows it copied. A second one of the same run (two parties at once)
/// violates the primary key: the later transaction rolls back whole.
pub(super) async fn mark(
    target: &AllTenantsTx,
    context: &RelocationContext,
    run: Uuid,
    copied: &[CopiedTable],
) -> Result<(), Error> {
    let tables: Vec<TenantTableRows> = copied
        .iter()
        .map(|table| TenantTableRows { table: table.table.clone(), rows: table.rows })
        .collect();
    let tables = serde_json::to_string(&tables).map_err(Error::internal)?;
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(MERGES))
        .columns(["tenant_id", "relocation_id", "tables", "created_at"].map(Alias::new))
        .values([
            context.target_tenant().as_uuid().into(),
            run.into(),
            tables.into(),
            Timestamp::now().into(),
        ])
        .map_err(|error| Error::internal(format!("relocation merge mark: {error}")))?;
    target.transaction.execute(&insert).await?;
    Ok(())
}

/// Deletes the mark of merge `run` once it is over (`done`, or ended by [`close`] and `failed`): the copy step cannot
/// commit any more.
//
// An toàn cả với bên chạy cũ còn dở bước chép: nó ghi dấu TRƯỚC rồi mới hỏi lease (`copy_rows`), nên bên ghi dấu được sau
// lần xoá này sẽ thấy lượt đã kết thúc và không commit.
pub(super) async fn forget(target: &Database, receiving: Uuid, run: Uuid) -> Result<(), Error> {
    let delete = Query::delete()
        .from_table(Alias::new(MERGES))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(receiving))
        .and_where(Expr::col(Alias::new("relocation_id")).eq(run))
        .to_owned();
    target.write().execute(&delete).await?;
    Ok(())
}
