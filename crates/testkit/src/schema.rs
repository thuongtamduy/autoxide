//! Snapshot of a database schema: tables, columns (name, type, nullable, default), indexes (name, columns,
//! unique) and constraints (foreign keys on both databases, `CHECK` on Postgres) — to compare the schema before and
//! after a migration down → up round trip and to pin it in a file (`migration-schema`).
//!
//! Two query branches: SQLite (`sqlite_master`, `pragma_table_info`, `pragma_index_list`,
//! `pragma_index_info`) and Postgres (`information_schema.columns`, `pg_index`). Output is sorted
//! deterministically so two snapshots compare with `==` and `Debug` output is easy to read when they differ.

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, QueryResult};

use crate::TestDatabaseError;

/// Schema snapshot. Obtained with [`schema_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SchemaSnapshot {
    /// Every table.
    pub tables: Vec<TableSnapshot>,
}

/// A table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableSnapshot {
    /// Table name.
    pub name: String,
    /// Columns.
    pub columns: Vec<ColumnSnapshot>,
    /// Indexes, sorted by name.
    pub indexes: Vec<IndexSnapshot>,
    /// Foreign keys (both databases) and `CHECK` constraints (Postgres only: SQLite keeps them only inside the
    /// `CREATE TABLE` text), as `FOREIGN KEY (a) REFERENCES t(b) ON DELETE …` / `CHECK (…)`, sorted.
    pub constraints: Vec<String>,
    /// SQLite: a virtual table or one of the shadow tables the database keeps for it (FTS5…), not a table that
    /// holds rows of its own. Always `false` on Postgres.
    pub virtual_table: bool,
}

/// A column.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColumnSnapshot {
    /// Column name.
    pub name: String,
    /// Type as the database reports it (lowercase).
    pub kind: String,
    /// The column accepts `NULL`.
    pub nullable: bool,
    /// Default value as the database reports it.
    pub default: Option<String>,
}

/// An index (including the implicit index of a primary key / unique constraint).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndexSnapshot {
    /// Index name.
    pub name: String,
    /// Indexed columns, in index order.
    pub columns: Vec<String>,
    /// A unique index.
    pub unique: bool,
}

impl SchemaSnapshot {
    /// Table names.
    pub fn table_names(&self) -> Vec<&str> {
        self.tables.iter().map(|table| table.name.as_str()).collect()
    }
}

/// Snapshots the schema of `database` (its write connection; SQLite or Postgres).
pub async fn schema_snapshot(
    database: &autoxide_kernel::database::Database,
) -> Result<SchemaSnapshot, TestDatabaseError> {
    snapshot_where(database.write(), |_| true).await
}

/// Like [`schema_snapshot`], on `database` (its write connection), only the tables whose name `keep` accepts (e.g.
/// the tables of one module).
pub async fn schema_snapshot_where(
    database: &autoxide_kernel::database::Database,
    keep: impl Fn(&str) -> bool,
) -> Result<SchemaSnapshot, TestDatabaseError> {
    snapshot_where(database.write(), keep).await
}

async fn snapshot_where(
    connection: &DatabaseConnection,
    keep: impl Fn(&str) -> bool,
) -> Result<SchemaSnapshot, TestDatabaseError> {
    let backend = connection.get_database_backend();
    let tables = match backend {
        DbBackend::Sqlite => {
            names(
                connection,
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name",
            )
            .await?
        }
        DbBackend::Postgres => {
            names(
                connection,
                "SELECT table_name::text FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_type = 'BASE TABLE' ORDER BY 1",
            )
            .await?
        }
        other => {
            return Err(TestDatabaseError(format!("schema snapshot does not support {other:?}")));
        }
    };
    let virtual_tables = match backend {
        DbBackend::Sqlite => names(
            connection,
            "SELECT name FROM pragma_table_list WHERE type IN ('virtual', 'shadow') ORDER BY name",
        )
        .await?,
        _ => Vec::new(),
    };
    let mut snapshot = SchemaSnapshot::default();
    for name in tables.into_iter().filter(|name| keep(name)) {
        let virtual_table = virtual_tables.contains(&name);
        let columns = columns(connection, backend, &name).await?;
        let mut indexes = indexes(connection, backend, &name).await?;
        indexes.sort_by(|a, b| a.name.cmp(&b.name));
        let mut constraints = constraints(connection, backend, &name).await?;
        constraints.sort();
        snapshot.tables.push(TableSnapshot { name, columns, indexes, constraints, virtual_table });
    }
    Ok(snapshot)
}

async fn rows(connection: &DatabaseConnection, sql: String) -> Result<Vec<QueryResult>, DbErr> {
    connection
        .query_all_raw(autoxide_kernel::database::statement(
            connection.get_database_backend(),
            sql,
            [],
        ))
        .await
}

async fn names(connection: &DatabaseConnection, sql: &str) -> Result<Vec<String>, DbErr> {
    rows(connection, sql.to_owned())
        .await?
        .iter()
        .map(|row| row.try_get_by_index::<String>(0))
        .collect()
}

/// A table name made only of letters, digits and `_` (module tables always are): safe to put directly into SQL.
fn checked(table: &str) -> Result<&str, TestDatabaseError> {
    if table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Ok(table)
    } else {
        Err(TestDatabaseError(format!("unexpected table name `{table}`")))
    }
}

async fn columns(
    connection: &DatabaseConnection,
    backend: DbBackend,
    table: &str,
) -> Result<Vec<ColumnSnapshot>, TestDatabaseError> {
    let table = checked(table)?;
    let sql = match backend {
        DbBackend::Sqlite => format!(
            "SELECT name, lower(type), CASE WHEN \"notnull\" = 0 AND pk = 0 THEN 1 ELSE 0 END, \
             dflt_value FROM pragma_table_info('{table}') ORDER BY cid"
        ),
        // `format_type` giữ độ dài / độ chính xác (`character varying(200)`, `numeric(12,2)`) mà
        // `information_schema.columns.data_type` bỏ mất.
        _ => format!(
            "SELECT a.attname::text, lower(format_type(a.atttypid, a.atttypmod)), \
             CASE WHEN a.attnotnull THEN 0 ELSE 1 END, pg_get_expr(d.adbin, d.adrelid)::text \
             FROM pg_attribute a \
             JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
             WHERE n.nspname = current_schema() AND c.relname = '{table}' AND c.relkind = 'r' \
             AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum"
        ),
    };
    let found = rows(connection, sql).await?;
    found
        .iter()
        .map(|row| {
            Ok(ColumnSnapshot {
                name: row.try_get_by_index::<String>(0)?,
                kind: row.try_get_by_index::<String>(1)?,
                nullable: row.try_get_by_index::<i32>(2)? == 1,
                default: row.try_get_by_index::<Option<String>>(3)?,
            })
        })
        .collect::<Result<_, DbErr>>()
        .map_err(Into::into)
}

async fn indexes(
    connection: &DatabaseConnection,
    backend: DbBackend,
    table: &str,
) -> Result<Vec<IndexSnapshot>, TestDatabaseError> {
    let table = checked(table)?;
    let sql = match backend {
        DbBackend::Sqlite => format!(
            "SELECT l.name, l.\"unique\", i.name FROM pragma_index_list('{table}') l \
             JOIN pragma_index_info(l.name) i ORDER BY l.name, i.seqno"
        ),
        _ => format!(
            "SELECT ic.relname::text, CASE WHEN ix.indisunique THEN 1 ELSE 0 END, a.attname::text \
             FROM pg_index ix \
             JOIN pg_class ic ON ic.oid = ix.indexrelid \
             JOIN pg_class tc ON tc.oid = ix.indrelid \
             JOIN pg_namespace n ON n.oid = tc.relnamespace \
             JOIN LATERAL unnest(ix.indkey) WITH ORDINALITY AS k(attnum, position) ON true \
             JOIN pg_attribute a ON a.attrelid = tc.oid AND a.attnum = k.attnum \
             WHERE n.nspname = current_schema() AND tc.relname = '{table}' \
             ORDER BY ic.relname, k.position"
        ),
    };
    let found = rows(connection, sql).await?;
    let mut indexes: Vec<IndexSnapshot> = Vec::new();
    for row in &found {
        let name = row.try_get_by_index::<String>(0)?;
        let unique = row.try_get_by_index::<i32>(1)? == 1;
        let column = row.try_get_by_index::<String>(2)?;
        match indexes.last_mut() {
            Some(index) if index.name == name => index.columns.push(column),
            _ => indexes.push(IndexSnapshot { name, columns: vec![column], unique }),
        }
    }
    Ok(indexes)
}

async fn constraints(
    connection: &DatabaseConnection,
    backend: DbBackend,
    table: &str,
) -> Result<Vec<String>, TestDatabaseError> {
    let table = checked(table)?;
    if backend == DbBackend::Postgres {
        let sql = format!(
            "SELECT pg_get_constraintdef(c.oid)::text FROM pg_constraint c \
             JOIN pg_class t ON t.oid = c.conrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             WHERE n.nspname = current_schema() AND t.relname = '{table}' AND c.contype IN ('f', 'c') \
             ORDER BY 1"
        );
        return Ok(names(connection, &sql).await?);
    }
    // SQLite: một dòng mỗi cột của khoá ngoại; gom theo `id` (khoá ngoại nhiều cột).
    let sql = format!(
        "SELECT id, \"from\", \"table\", \"to\", on_delete FROM pragma_foreign_key_list('{table}') \
         ORDER BY id, seq"
    );
    let mut keys: Vec<ForeignKey> = Vec::new();
    for row in &rows(connection, sql).await? {
        let id = row.try_get_by_index::<i64>(0)?;
        let from = row.try_get_by_index::<String>(1)?;
        let target = row.try_get_by_index::<String>(2)?;
        let to = row.try_get_by_index::<Option<String>>(3)?.unwrap_or_default();
        let on_delete = row.try_get_by_index::<String>(4)?;
        match keys.last_mut() {
            Some(key) if key.id == id => {
                key.from.push(from);
                key.to.push(to);
            }
            _ => keys.push(ForeignKey { id, from: vec![from], target, to: vec![to], on_delete }),
        }
    }
    Ok(keys
        .into_iter()
        .map(|key| {
            format!(
                "FOREIGN KEY ({}) REFERENCES {}({}) ON DELETE {}",
                key.from.join(", "),
                key.target,
                key.to.join(", "),
                key.on_delete
            )
        })
        .collect())
}

// Một khoá ngoại của SQLite, gom từ các dòng (mỗi cột một dòng) của `pragma_foreign_key_list`.
struct ForeignKey {
    id: i64,
    from: Vec<String>,
    target: String,
    to: Vec<String>,
    on_delete: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestDatabase;

    #[tokio::test]
    async fn schema_snapshot_doc_bang_cot_index_tren_ca_hai_database() {
        TestDatabase::run(async |test| {
            let database = test.connect().await.unwrap();
            let connection = database.write();
            for sql in [
                "CREATE TABLE demo_items (id varchar(36) PRIMARY KEY, name varchar(50) NOT NULL, \
                 note text, rank integer DEFAULT 0)",
                "CREATE UNIQUE INDEX demo_items_name_unique ON demo_items (name, rank)",
                "CREATE INDEX demo_items_note_idx ON demo_items (note)",
            ] {
                connection
                    .execute_raw(autoxide_kernel::database::statement(
                        connection.get_database_backend(),
                        sql,
                        [],
                    ))
                    .await
                    .unwrap();
            }
            let snapshot = schema_snapshot(&database).await.unwrap();
            assert_eq!(snapshot.table_names(), ["demo_items"]);
            let table = &snapshot.tables[0];
            let columns: Vec<(&str, bool)> = table
                .columns
                .iter()
                .map(|column| (column.name.as_str(), column.nullable))
                .collect();
            assert_eq!(columns, [("id", false), ("name", false), ("note", true), ("rank", true)]);
            assert!(table.columns[3].default.as_deref().is_some_and(|value| value.contains('0')));
            let unique =
                table.indexes.iter().find(|index| index.name == "demo_items_name_unique").unwrap();
            assert_eq!(
                (unique.columns.clone(), unique.unique),
                (vec!["name".to_owned(), "rank".to_owned()], true)
            );
            let plain =
                table.indexes.iter().find(|index| index.name == "demo_items_note_idx").unwrap();
            assert!(!plain.unique);
            // Chụp lại: y hệt.
            assert_eq!(schema_snapshot(&database).await.unwrap(), snapshot);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
