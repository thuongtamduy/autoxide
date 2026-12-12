//! A read replica that lags ([`TestDatabase::freeze_reads`]): the reads of a `Database` keep seeing the data as it was
//! when the test froze them, while writes and `read_latest()` see every commit — on SQLite and Postgres alike. A test
//! catches with it the bug class "decides on data read from `read()`": with a replica configured
//! (`DATABASE_READ_URL`), `read()` may not see a row the same request (or the job before it) has just written.
//!
//! How the still copy is made:
//! - SQLite: `VACUUM INTO` a file next to the test database, opened read-only.
//! - Postgres: every table of the current schema copied into a new schema of the same database (`CREATE TABLE …
//!   (LIKE … INCLUDING ALL)` + `INSERT … SELECT`); the read pool opens the same database with
//!   `search_path = <copy>, public`, so unqualified table names resolve to the copy (extension functions such as
//!   `pg_trgm`'s stay reachable in `public`). No new database, no connection to close.

use autoxide_kernel::database::Database;
use sea_orm::{ConnectionTrait as _, DbBackend, Statement};

use crate::host_bridge::{break_read_replica, serve_reads_from};
use crate::{Cleanup, TestDatabase, TestDatabaseError};

impl TestDatabase {
    /// Freezes the reads of `database` (and of every clone of it, so an app already built follows): from now on
    /// `read()` and every read handle see the data as it is now, like a read replica that stopped replicating;
    /// writes, `read_latest()` and the kernel's reads of the latest commit still see everything. Once per `database`.
    /// Call it between steps, not while a write transaction is open.
    pub async fn freeze_reads(&self, database: &Database) -> Result<(), TestDatabaseError> {
        let id = uuid::Uuid::now_v7().simple().to_string();
        let url = match &self.cleanup {
            Cleanup::SqliteDirectory(directory) => {
                let path = directory.join(format!("replica-{id}.sqlite"));
                let quoted = path.display().to_string().replace('\'', "''");
                database.write().execute_unprepared(&format!("VACUUM INTO '{quoted}'")).await?;
                format!("sqlite://{}", path.display())
            }
            Cleanup::PostgresDatabase { name, .. } => {
                // Bản chụp nằm trong database của `database`, pool đọc mở theo URL của test: phải là một database,
                // không thì `search_path` rơi về `public` của database kia và đọc dữ liệu sống của nó, không báo gì.
                let current = database
                    .write()
                    .query_one_raw(Statement::from_string(
                        DbBackend::Postgres,
                        "SELECT current_database()::text AS name",
                    ))
                    .await?
                    .map(|row| row.try_get::<String>("", "name"))
                    .transpose()?;
                if current.as_deref() != Some(name.as_str()) {
                    return Err(TestDatabaseError(
                        "freeze_reads takes the `Database` of this test database (not an extra one)".to_owned(),
                    ));
                }
                let schema = format!("replica_{id}");
                copy_schema(database, &schema).await?;
                let options = format!("options=-c%20search_path%3D{schema}%2Cpublic");
                let separator = if self.url.contains('?') { '&' } else { '?' };
                format!("{}{separator}{options}", self.url)
            }
        };
        serve_reads_from(database, &url).await.map_err(|error| TestDatabaseError(error.to_string()))
    }

    /// Makes the read replica of `database` (and of every clone) stop answering: reads on `read()` fail and
    /// `Database::ping_read_replica` reports the failure; the main database works. Once per `database`.
    pub async fn break_read_replica(&self, database: &Database) -> Result<(), TestDatabaseError> {
        break_read_replica(database).await.map_err(|error| TestDatabaseError(error.to_string()))
    }
}

// Chép mọi bảng của schema hiện tại sang schema `schema` (tên do test kit sinh: chữ thường, số, `_`). Một transaction
// REPEATABLE READ (đọc danh sách bảng và mọi bảng trên cùng một ảnh): bản chụp nhất quán như bản sao thật, kể cả khi
// worker nền của app đang ghi.
async fn copy_schema(database: &Database, schema: &str) -> Result<(), TestDatabaseError> {
    use sea_orm::TransactionTrait as _;
    let transaction = database
        .write()
        .begin_with_config(Some(sea_orm::IsolationLevel::RepeatableRead), None)
        .await?;
    let rows = transaction
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_schema()::text AS source, tablename::text AS name FROM pg_tables \
             WHERE schemaname = current_schema() ORDER BY tablename",
        ))
        .await?;
    let mut sql = format!("CREATE SCHEMA \"{schema}\";");
    for row in &rows {
        let source: String = row.try_get("", "source")?;
        let name: String = row.try_get("", "name")?;
        let (source, name) = (quote(&source), quote(&name));
        sql.push_str(&format!(
            " CREATE TABLE \"{schema}\".{name} (LIKE {source}.{name} INCLUDING ALL);\
             INSERT INTO \"{schema}\".{name} SELECT * FROM {source}.{name};"
        ));
    }
    transaction.execute_unprepared(&sql).await?;
    transaction.commit().await?;
    Ok(())
}

// Tên trong nháy kép của Postgres (nháy kép bên trong nhân đôi).
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
