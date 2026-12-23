//! Copy **with row filtering and column overrides** (split / merge of tenants,
//! `tenancy::relocate`): the same way of reading by the source's column type and writing by the target's
//! column type as [`TenantTables::copy`], but
//!
//! - only the rows that satisfy an SQL condition (e.g. "node belongs to branch N", "the parent row goes
//!   along");
//! - each row goes through an override function before being written (change `tenant_id`, change the parent
//!   node of the branch root, re-encrypt secrets for the new tenant...);
//! - optionally skip rows whose key already exists at the target (`ON CONFLICT DO NOTHING`, behaving the
//!   same on SQLite and Postgres): a merge meets the very rows already copied by a split.
//!
//! Also reads the table structure in the database (primary key, unique indexes, foreign keys) so the plan
//! finds conflicts before copying, not in the middle of it.

use crate::time::{Date, Precision, Timestamp};
use sea_orm::sea_query::{Condition, OnConflict};

use super::{
    BATCH_ROWS, Column, Kind, TENANT_COLUMN, TenantTables, TransferError, convert, fresh, read,
};
use crate::database::Database;
use futures_util::TryStreamExt as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query, SimpleExpr, Value};
use sea_orm::{ConnectionTrait, DatabaseBackend, StreamTrait};

/// A row read from the source: column names and values, in the source's column order.
#[derive(Debug, Clone)]
pub(crate) struct Row(Vec<(String, Value)>);

impl Row {
    pub(crate) fn get(&self, column: &str) -> Option<&Value> {
        self.0.iter().find(|(name, _)| name == column).map(|(_, value)| value)
    }

    /// Sets the value of column `column` (a column that does not exist: ignored, the table has no such column).
    pub(crate) fn set(&mut self, column: &str, value: Value) {
        if let Some(slot) = self.0.iter_mut().find(|(name, _)| name == column) {
            slot.1 = value;
        }
    }

    pub(crate) fn uuid(&self, column: &str) -> Option<uuid::Uuid> {
        match self.get(column) {
            Some(Value::Uuid(Some(id))) => Some(*id),
            Some(Value::String(Some(text))) => text.parse().ok(),
            _ => None,
        }
    }

    /// A boolean column (`true` / non-zero integer, as each database stores it).
    pub(crate) fn flag(&self, column: &str) -> bool {
        match self.get(column) {
            Some(Value::Bool(Some(value))) => *value,
            Some(Value::SmallInt(Some(value))) => *value != 0,
            Some(Value::Int(Some(value))) => *value != 0,
            Some(Value::BigInt(Some(value))) => *value != 0,
            _ => false,
        }
    }

    pub(crate) fn text(&self, column: &str) -> Option<&str> {
        match self.get(column) {
            Some(Value::String(Some(text))) => Some(text.as_str()),
            _ => None,
        }
    }
}

/// A function that overrides a row before it is written to the target.
pub(crate) type Rewrite<'a> = &'a (dyn Fn(&mut Row) -> Result<(), TransferError> + Sync);

/// A stable text form of a value, to compare keys between two databases (`None` = `NULL`).
pub(crate) fn canonical(value: &Value) -> Option<String> {
    match value {
        Value::Uuid(value) => value.map(|id| id.to_string()),
        Value::Enum(_) => Timestamp::from_sql_value(value)
            .map(|at| at.to_rfc3339_opts(Precision::Micros, true))
            .or_else(|| Date::from_sql_value(value).map(|day| day.to_string())),
        Value::String(value) => value.clone(),
        Value::SmallInt(value) => value.map(|number| number.to_string()),
        Value::Int(value) => value.map(|number| number.to_string()),
        Value::BigInt(value) => value.map(|number| number.to_string()),
        Value::Bool(value) => value.map(|flag| flag.to_string()),
        Value::Double(value) => value.map(|number| number.to_string()),
        Value::Bytes(value) => value.as_ref().map(|bytes| format!("{bytes:?}")),
        _ => None,
    }
}

impl TenantTables {
    fn plan_of(&self, table: &str) -> Result<&super::TablePlan, TransferError> {
        self.tables.iter().find(|plan| plan.name == table).ok_or_else(|| {
            TransferError(format!("`{table}` is not a tenant-level table of the installed modules"))
        })
    }

    /// Whether table `table` is in the list.
    pub(crate) fn contains(&self, table: &str) -> bool {
        self.tables.iter().any(|plan| plan.name == table)
    }

    /// Whether table `table` has column `column` at the source.
    pub(crate) fn has_column(&self, table: &str, column: &str) -> bool {
        self.plan_of(table).is_ok_and(|plan| plan.from.iter().any(|found| found.name == column))
    }

    /// Whether column `column` of `table` is a UUID.
    pub(crate) fn is_uuid_column(&self, table: &str, column: &str) -> bool {
        self.plan_of(table).is_ok_and(|plan| {
            plan.from.iter().any(|found| found.name == column && found.kind == Kind::Uuid)
        })
    }

    /// Counts the rows of `table` that satisfy `condition` at `database` (read through a connection that sees
    /// the latest data).
    pub(crate) async fn count_matching(
        &self,
        database: &Database,
        table: &str,
        condition: Condition,
    ) -> Result<u64, TransferError> {
        count_condition(fresh(database), table, condition).await
    }

    /// Deletes the rows of `table` that satisfy `condition`, through `connection` (the caller's transaction).
    pub(crate) async fn delete_matching<C: ConnectionTrait>(
        &self,
        connection: &C,
        table: &str,
        condition: Condition,
    ) -> Result<u64, TransferError> {
        let mut delete = Query::delete();
        delete.from_table(Alias::new(table)).cond_where(condition);
        Ok(connection.execute(&delete).await?.rows_affected())
    }

    /// The values (in text form, [`canonical`]) of the columns `columns` in every row of `table` that satisfies
    /// `condition`, read through `connection`.
    pub(crate) async fn values<C: ConnectionTrait>(
        &self,
        connection: &C,
        table: &str,
        columns: &[String],
        condition: Condition,
    ) -> Result<Vec<Vec<Option<String>>>, TransferError> {
        let plan = self.plan_of(table)?;
        let mut wanted = Vec::with_capacity(columns.len());
        for name in columns {
            let column =
                plan.from.iter().find(|column| &column.name == name).ok_or_else(|| {
                    TransferError(format!("column `{table}.{name}` does not exist"))
                })?;
            wanted.push(column.clone());
        }
        let mut select = Query::select();
        select.from(Alias::new(table)).cond_where(condition);
        for column in &wanted {
            select.column(Alias::new(&column.name));
        }
        if wanted.is_empty() {
            // Khoá chỉ gồm `tenant_id`: mỗi dòng một khoá rỗng.
            select.expr(Expr::cust("1"));
        }
        let backend = connection.get_database_backend();
        let rows = connection.query_all_raw(backend.build(&select)).await?;
        let mut found = Vec::with_capacity(rows.len());
        for row in rows {
            let mut values = Vec::with_capacity(wanted.len());
            for column in &wanted {
                values.push(canonical(&read(&row, column)?));
            }
            found.push(values);
        }
        Ok(found)
    }

    /// Copies the rows of `table` that satisfy `condition` from `source` into `target` (the caller's
    /// transaction on the target database), each row going through `rewrite` before being written.
    /// `skip_existing`: a row whose key (primary or unique) already exists at the target is skipped,
    /// without an error. Returns the number of rows of `table` satisfying `condition`, all of which are at the target
    /// once the call succeeds (written now, or skipped because already there): a copy run again after an
    /// interruption reports the same number as an uninterrupted one.
    pub(crate) async fn copy_where<C: ConnectionTrait>(
        &self,
        source: &Database,
        target: &C,
        table: &str,
        condition: Condition,
        rewrite: Rewrite<'_>,
        skip_existing: bool,
    ) -> Result<u64, TransferError> {
        let plan = self.plan_of(table)?;
        crate::database::unbounded(target).await?;
        // Đọc nguồn trong snapshot không trần thời gian câu (bảng lớn chép lâu).
        let snapshot = source.begin_fresh_snapshot().await?;
        let connection = &snapshot;
        let mut select = Query::select();
        select.from(Alias::new(table)).cond_where(condition);
        for column in &plan.from {
            select.column(Alias::new(&column.name));
        }
        let backend = ConnectionTrait::get_database_backend(connection);
        // Khối riêng: luồng (mượn snapshot) hết trước khi commit snapshot.
        let written = {
            let rows = connection.stream_raw(backend.build(&select)).await?;
            // `pin!`: luồng của database có thể tự trỏ vào mình; ghim nó tại chỗ để đọc dần.
            let mut rows = std::pin::pin!(rows);
            let mut batch = Vec::with_capacity(BATCH_ROWS);
            let mut written = 0_u64;
            while let Some(found) = rows.try_next().await? {
                written += 1;
                let mut values = Vec::with_capacity(plan.from.len());
                for column in &plan.from {
                    values.push((column.name.clone(), read(&found, column)?));
                }
                let mut row = Row(values);
                rewrite(&mut row)?;
                batch.push(target_values(plan, row, table)?);
                if batch.len() == BATCH_ROWS {
                    insert_batch(
                        target,
                        table,
                        &plan.from,
                        std::mem::take(&mut batch),
                        skip_existing,
                    )
                    .await?;
                }
            }
            if !batch.is_empty() {
                insert_batch(target, table, &plan.from, batch, skip_existing).await?;
            }
            written
        };
        snapshot.commit().await?;
        Ok(written)
    }
}

/// The value of `row` by the column type at the target.
fn target_values(
    plan: &super::TablePlan,
    row: Row,
    table: &str,
) -> Result<Vec<SimpleExpr>, TransferError> {
    let mut values = Vec::with_capacity(plan.from.len());
    for (name, value) in row.0 {
        let kind = plan
            .to
            .iter()
            .find(|column| column.name == name)
            .map(|column| column.kind)
            .ok_or_else(|| {
                TransferError(format!(
                    "column `{table}.{name}` is missing in the target: apply the same migrations \
                     to both"
                ))
            })?;
        values.push(SimpleExpr::Value(convert(value, kind, table, &name)?));
    }
    Ok(values)
}

async fn insert_batch<C: ConnectionTrait>(
    target: &C,
    table: &str,
    columns: &[Column],
    rows: Vec<Vec<SimpleExpr>>,
    skip_existing: bool,
) -> Result<(), TransferError> {
    let mut insert = Query::insert();
    insert.into_table(Alias::new(table));
    insert.columns(columns.iter().map(|column| Alias::new(&column.name)));
    for row in rows {
        insert.values(row).map_err(|error| TransferError(error.to_string()))?;
    }
    if skip_existing {
        insert.on_conflict(OnConflict::new().do_nothing().to_owned());
    }
    target.execute(&insert).await?;
    Ok(())
}

async fn count_condition<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    condition: Condition,
) -> Result<u64, TransferError> {
    let mut select = Query::select();
    select
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("rows"))
        .from(Alias::new(table))
        .cond_where(condition);
    let backend = connection.get_database_backend();
    let row = connection.query_one_raw(backend.build(&select)).await?;
    let rows: i64 = match row {
        Some(row) => row.try_get("", "rows")?,
        None => 0,
    };
    u64::try_from(rows).map_err(|error| TransferError(error.to_string()))
}

/// The condition `tenant_id = tenant` of a tenant-level table.
pub(crate) fn tenant_is(tenant: crate::tenancy::TenantId) -> Condition {
    Condition::all().add(Expr::col(Alias::new(TENANT_COLUMN)).eq(tenant.as_uuid()))
}

/// A foreign key on one column (`tenant_id` aside): `table.column` points at `parent.parent_column`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeignKey {
    pub(crate) column: String,
    pub(crate) parent: String,
    pub(crate) parent_column: String,
}

/// The primary key columns of `table`, in key order.
pub(crate) async fn primary_key<C: ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Vec<String>, TransferError> {
    let backend = connection.get_database_backend();
    let statement = match backend {
        DatabaseBackend::Sqlite => crate::database::statement(
            backend,
            "SELECT name FROM pragma_table_info(?) WHERE pk > 0 ORDER BY pk",
            [table.into()],
        ),
        DatabaseBackend::Postgres => crate::database::statement(
            backend,
            "SELECT a.attname::text AS name FROM pg_index i JOIN pg_attribute a \
             ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = to_regclass($1) AND i.indisprimary \
             ORDER BY array_position(i.indkey::int2[], a.attnum)",
            [table.into()],
        ),
        other => return Err(TransferError(format!("unsupported database {other:?}"))),
    };
    let rows = connection.query_all_raw(statement).await?;
    rows.iter().map(|row| row.try_get::<String>("", "name").map_err(Into::into)).collect()
}

/// A unique index of plain columns: its columns, and whether it covers live rows only (the condition of
/// `Index::live_only`, a table with a trash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UniqueIndex {
    pub columns: Vec<String>,
    pub live_only: bool,
}

/// The unique indexes (not the primary key) of `table` that consist only of plain columns, with no condition or
/// with the live-rows condition of a trash. Other partial indexes and expression indexes are skipped (the plan
/// cannot compare them; the copy command still reports an error if it hits one).
pub(crate) async fn unique_indexes<C: ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Vec<UniqueIndex>, TransferError> {
    let backend = connection.get_database_backend();
    match backend {
        DatabaseBackend::Sqlite => {
            let list = connection
                .query_all_raw(crate::database::statement(
                    backend,
                    "SELECT name, origin, partial FROM pragma_index_list(?) WHERE \"unique\" = 1",
                    [table.into()],
                ))
                .await?;
            let mut indexes = Vec::new();
            for index in list {
                let name: String = index.try_get("", "name")?;
                let origin: String = index.try_get("", "origin")?;
                let partial: i64 = index.try_get("", "partial")?;
                if origin == "pk" {
                    continue;
                }
                // Index có điều kiện: chỉ nhận điều kiện "dòng sống" của thùng rác (đọc từ câu `CREATE INDEX`).
                let live_only = if partial == 0 {
                    false
                } else {
                    let sql: Option<String> = connection
                        .query_one_raw(crate::database::statement(
                            backend,
                            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?",
                            [name.clone().into()],
                        ))
                        .await?
                        .map(|row| row.try_get::<Option<String>>("", "sql"))
                        .transpose()?
                        .flatten();
                    let predicate = sql.as_deref().and_then(|sql| {
                        let upper = sql.to_ascii_uppercase();
                        upper.rfind(" WHERE ").map(|at| sql[at + 7..].to_owned())
                    });
                    if !predicate.as_deref().is_some_and(is_live_only) {
                        continue;
                    }
                    true
                };
                let columns = connection
                    .query_all_raw(crate::database::statement(
                        backend,
                        "SELECT name FROM pragma_index_info(?) ORDER BY seqno",
                        [name.into()],
                    ))
                    .await?;
                let mut names = Vec::new();
                let mut expression = false;
                for column in columns {
                    match column.try_get::<Option<String>>("", "name")? {
                        Some(name) => names.push(name),
                        // Cột là biểu thức: bỏ cả index (như Postgres, `indexprs IS NULL`). Chỉ bỏ phần trước thì
                        // `(lower(email), tenant_id)` thành "unique trên `tenant_id`" — xung đột giả khi tách khách.
                        None => expression = true,
                    }
                }
                if !expression && !names.is_empty() {
                    indexes.push(UniqueIndex { columns: names, live_only });
                }
            }
            Ok(indexes)
        }
        DatabaseBackend::Postgres => {
            let rows = connection
                .query_all_raw(crate::database::statement(
                    backend,
                    "SELECT c.relname::text AS index_name, a.attname::text AS name, \
                     pg_get_expr(i.indpred, i.indrelid) AS predicate \
                     FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
                     JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
                     WHERE i.indrelid = to_regclass($1) AND i.indisunique AND NOT i.indisprimary \
                     AND i.indexprs IS NULL \
                     ORDER BY c.relname, array_position(i.indkey::int2[], a.attnum)",
                    [table.into()],
                ))
                .await?;
            let mut indexes: Vec<(String, UniqueIndex)> = Vec::new();
            for row in rows {
                let index: String = row.try_get("", "index_name")?;
                let name: String = row.try_get("", "name")?;
                let predicate: Option<String> = row.try_get("", "predicate")?;
                // Index có điều kiện khác "dòng sống" của thùng rác: bỏ (như SQLite).
                let live_only = match predicate.as_deref() {
                    None => false,
                    Some(predicate) if is_live_only(predicate) => true,
                    Some(_) => continue,
                };
                match indexes.last_mut() {
                    Some((last, unique)) if *last == index => unique.columns.push(name),
                    _ => indexes.push((index, UniqueIndex { columns: vec![name], live_only })),
                }
            }
            Ok(indexes.into_iter().map(|(_, unique)| unique).collect())
        }
        other => Err(TransferError(format!("unsupported database {other:?}"))),
    }
}

/// Whether the condition of a partial index is the live-rows condition of a trash (`"deleted_at" IS NULL`, which
/// Postgres prints back as `(deleted_at IS NULL)`).
fn is_live_only(predicate: &str) -> bool {
    let plain: String = predicate
        .chars()
        .filter(|c| !matches!(c, '"' | '`' | '(' | ')' | '[' | ']') && !c.is_whitespace())
        .collect();
    plain.eq_ignore_ascii_case("deleted_atisnull")
}

/// The foreign keys of `table` on one column, `tenant_id` aside: a key on (`tenant_id`, `parent_id`) to (`tenant_id`, `id`)
/// counts as `parent_id` to `id`. Wider keys are left out.
pub(crate) async fn foreign_keys<C: ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Vec<ForeignKey>, TransferError> {
    let backend = connection.get_database_backend();
    let statement = match backend {
        DatabaseBackend::Sqlite => crate::database::statement(
            backend,
            "SELECT id, seq, \"from\" AS col, \"table\" AS parent, \"to\" AS parent_col \
             FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
            [table.into()],
        ),
        DatabaseBackend::Postgres => crate::database::statement(
            backend,
            "SELECT con.oid::bigint AS id, k.seq - 1 AS seq, a.attname::text AS col, \
             cf.relname::text AS parent, af.attname::text AS parent_col \
             FROM pg_constraint con \
             CROSS JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS k(child, parent, seq) \
             JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.child \
             JOIN pg_class cf ON cf.oid = con.confrelid \
             JOIN pg_attribute af ON af.attrelid = con.confrelid AND af.attnum = k.parent \
             WHERE con.contype = 'f' AND con.conrelid = to_regclass($1) ORDER BY con.oid, k.seq",
            [table.into()],
        ),
        other => return Err(TransferError(format!("unsupported database {other:?}"))),
    };
    let mut keys: std::collections::BTreeMap<i64, Vec<ForeignKey>> =
        std::collections::BTreeMap::new();
    for row in connection.query_all_raw(statement).await? {
        let parent: String = row.try_get("", "parent")?;
        // SQLite để trống cột đích khi foreign key trỏ khoá chính của bảng cha: theo đúng thứ tự cột của khoá chính.
        let parent_column = match row.try_get::<Option<String>>("", "parent_col")? {
            Some(column) => column,
            None => {
                let at = usize::try_from(row.try_get::<i64>("", "seq")?).unwrap_or_default();
                primary_key(connection, &parent).await?.into_iter().nth(at).unwrap_or_default()
            }
        };
        let column = ForeignKey { column: row.try_get("", "col")?, parent, parent_column };
        keys.entry(row.try_get("", "id")?).or_default().push(column);
    }
    let one = |mut columns: Vec<ForeignKey>| {
        if columns.len() > 1 {
            columns.retain(|key| key.column != TENANT_COLUMN || key.parent_column != TENANT_COLUMN);
        }
        columns.pop().filter(|_| columns.is_empty())
    };
    Ok(keys.into_values().filter_map(one).collect())
}
