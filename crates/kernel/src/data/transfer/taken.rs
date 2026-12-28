//! Which rows of a tenant another database cannot take: another tenant already holds their key there.

use std::collections::HashSet;

use futures_util::TryStreamExt as _;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, Value};
use sea_orm::{ConnectionTrait, StreamTrait as _};

use super::filtered::{canonical, primary_key, tenant_is, unique_indexes};
use super::{
    BATCH_ROWS, Column, CopiedTable, Kind, TENANT_COLUMN, TablePlan, TenantTables, TransferError,
    convert, fresh, read,
};
use crate::database::Database;
use crate::tenancy::TenantId;

/// Columns whose values are unique in the whole table, across tenants.
struct SharedKey {
    columns: Vec<String>,
    /// Only the rows not in the trash count.
    live_only: bool,
}

impl TenantTables {
    /// The tables where rows of `tenant` at `source` have a primary key or a unique value that a row of another tenant
    /// has at `target`, with the number of such rows. Only keys without `tenant_id` can meet: the ids a split keeps in
    /// both databases, for example. Reads the source row by row, never a whole table in memory.
    pub(crate) async fn taken(
        &self,
        source: &Database,
        target: &Database,
        tenant: TenantId,
    ) -> Result<Vec<CopiedTable>, TransferError> {
        let mut taken = Vec::new();
        for table in &self.tables {
            // Đích không có dòng của khách khác: khỏi đọc khoá nào ở nguồn.
            if !has_others(target, &table.name, tenant).await? {
                continue;
            }
            let mut rows = 0;
            for key in shared_keys(target, &table.name).await? {
                rows += held(table, &key, (source, target), tenant).await?;
            }
            if rows > 0 {
                taken.push(CopiedTable::new(table.name.clone(), rows));
            }
        }
        Ok(taken)
    }
}

fn others(tenant: TenantId) -> Condition {
    Condition::all().add(Expr::col(Alias::new(TENANT_COLUMN)).ne(tenant.as_uuid()))
}

async fn has_others(
    target: &Database,
    table: &str,
    tenant: TenantId,
) -> Result<bool, TransferError> {
    let select = Query::select()
        .expr(Expr::val(1))
        .from(Alias::new(table))
        .cond_where(others(tenant))
        .limit(1)
        .to_owned();
    Ok(fresh(target).query_one(&select).await?.is_some())
}

async fn shared_keys(target: &Database, table: &str) -> Result<Vec<SharedKey>, TransferError> {
    let connection = fresh(target);
    let primary = primary_key(connection, table).await?;
    let mut keys = vec![SharedKey { columns: primary, live_only: false }];
    keys.extend(
        unique_indexes(connection, table)
            .await?
            .into_iter()
            .map(|index| SharedKey { columns: index.columns, live_only: index.live_only }),
    );
    keys.retain(|key| {
        !key.columns.is_empty() && !key.columns.iter().any(|column| column == TENANT_COLUMN)
    });
    Ok(keys)
}

/// The rows of `tenant` at the source whose `key` another tenant holds at the target.
async fn held(
    table: &TablePlan,
    key: &SharedKey,
    (source, target): (&Database, &Database),
    tenant: TenantId,
) -> Result<u64, TransferError> {
    let columns = |side: &[Column]| -> Result<Vec<Column>, TransferError> {
        key.columns
            .iter()
            .map(|name| {
                side.iter().find(|column| &column.name == name).cloned().ok_or_else(|| {
                    TransferError(format!(
                        "column `{}.{name}` is missing in one of the two databases",
                        table.name
                    ))
                })
            })
            .collect()
    };
    let (from, to) = (columns(&table.from)?, columns(&table.to)?);
    // Tra theo cột chọn lọc nhất của khoá: một UUID, không có thì một chuỗi, không có nữa thì cột đầu.
    let of_kind = |kind| from.iter().position(|column| column.kind == kind);
    let lookup = of_kind(Kind::Uuid).or_else(|| of_kind(Kind::Text)).unwrap_or(0);
    let live = |condition: Condition| {
        if key.live_only {
            condition.add(Expr::col(Alias::new(crate::db::trash::DELETED_AT)).is_null())
        } else {
            condition
        }
    };
    let mut select = Query::select();
    select.from(Alias::new(&table.name)).cond_where(live(tenant_is(tenant)));
    for column in &from {
        select.column(Alias::new(&column.name));
    }
    let snapshot = source.begin_fresh_snapshot().await?;
    let backend = ConnectionTrait::get_database_backend(&snapshot);
    let batch = Batch { table: &table.name, columns: &to, lookup, among: live(others(tenant)) };
    // Khối riêng: luồng (mượn snapshot) hết trước khi commit snapshot.
    let found = {
        let rows = snapshot.stream_raw(backend.build(&select)).await?;
        let mut rows = std::pin::pin!(rows);
        let (mut found, mut waiting) = (0, Vec::with_capacity(BATCH_ROWS));
        while let Some(row) = rows.try_next().await? {
            let values = from
                .iter()
                .map(|column| read(&row, column))
                .collect::<Result<Vec<Value>, TransferError>>()?;
            waiting.push(values);
            if waiting.len() == BATCH_ROWS {
                found += batch.held(target, std::mem::take(&mut waiting)).await?;
            }
        }
        found + batch.held(target, waiting).await?
    };
    snapshot.commit().await?;
    Ok(found)
}

/// How a batch of keys is looked up at the target.
struct Batch<'a> {
    table: &'a str,
    columns: &'a [Column],
    /// Position of the column the lookup goes by.
    lookup: usize,
    among: Condition,
}

impl Batch<'_> {
    async fn held(&self, target: &Database, keys: Vec<Vec<Value>>) -> Result<u64, TransferError> {
        let column = &self.columns[self.lookup];
        let mut wanted = HashSet::with_capacity(keys.len());
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            // NULL không trùng với gì trong unique index.
            let Some(text) = key.iter().map(canonical).collect::<Option<Vec<String>>>() else {
                continue;
            };
            wanted.insert(text);
            if let Some(value) = key.into_iter().nth(self.lookup) {
                values.push(convert(value, column.kind, self.table, &column.name)?);
            }
        }
        if values.is_empty() {
            return Ok(0);
        }
        let mut select = Query::select();
        select
            .from(Alias::new(self.table))
            .cond_where(self.among.clone())
            .and_where(Expr::col(Alias::new(&column.name)).is_in(values));
        for column in self.columns {
            select.column(Alias::new(&column.name));
        }
        let mut held = 0;
        for row in fresh(target).query_all(&select).await? {
            let key = self
                .columns
                .iter()
                .map(|column| Ok(canonical(&read(&row, column)?)))
                .collect::<Result<Option<Vec<String>>, TransferError>>()?;
            held += u64::from(key.is_some_and(|key| wanted.contains(&key)));
        }
        Ok(held)
    }
}
