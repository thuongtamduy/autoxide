//! What a module still keeps about a person: the id of the person, looked for in every column of the module's tables. A
//! module that copies something about people (a scanner, a report) checks with it that nothing stays, or comes back, after
//! the account was deleted.

use sea_orm::{DatabaseConnection, DbBackend};
use uuid::Uuid;

use crate::ownership::{owner, query_names, tables_sql, unsupported};
use crate::{TestApp, TestDatabaseError};

/// Tables of the kernel in a module's prefix that keep their rows for a time of their own, whatever the module does.
const KERNEL_TABLES: [&str; 5] = ["events", "jobs", "migrations", "throttle", "antispam_nonces"];

impl TestApp {
    /// The columns (`<table>.<column>`, sorted) of the tables `<module>_…` where the id `person` still is: as an id, or
    /// inside a text, JSON or bytes. Empty: the module keeps nothing under that id. The tables the kernel keeps for the
    /// module (events, jobs, migrations, throttle) are not looked at. Reads the app's own database, not the one of a
    /// tenant with a dedicated database.
    ///
    /// Only the id is looked for: a name or an email address the module copied is not found. Experimental tier: feature
    /// `unstable` of the test kit.
    pub async fn left_of_person(
        &self,
        module: &str,
        person: Uuid,
    ) -> Result<Vec<String>, TestDatabaseError> {
        left_of_person(self.database().write(), module, person).await
    }
}

async fn left_of_person(
    connection: &DatabaseConnection,
    module: &str,
    person: Uuid,
) -> Result<Vec<String>, TestDatabaseError> {
    let backend = connection.get_database_backend();
    let mut left = Vec::new();
    for table in query_names(connection, tables_sql(backend)?).await? {
        if owner(&table, &[module]).is_none()
            || table.strip_prefix(module).is_some_and(|rest| KERNEL_TABLES.contains(&&rest[1..]))
        {
            continue;
        }
        for column in query_names(connection, columns_sql(backend, &table)?).await? {
            let found = query_names(connection, holds_sql(backend, &table, &column, person)?);
            if !found.await?.is_empty() {
                left.push(format!("{table}.{column}"));
            }
        }
    }
    left.sort();
    Ok(left)
}

// Tên bảng / cột lấy từ chính danh mục của database, nằm trong dấu nháy: chỉ cần nhân đôi dấu nháy.
fn quoted(name: &str, quote: char) -> String {
    format!("{quote}{}{quote}", name.replace(quote, &format!("{quote}{quote}")))
}

/// Statement listing the columns of `table`.
fn columns_sql(backend: DbBackend, table: &str) -> Result<String, TestDatabaseError> {
    let table = quoted(table, '\'');
    match backend {
        DbBackend::Sqlite => Ok(format!("SELECT name FROM pragma_table_info({table})")),
        DbBackend::Postgres => Ok(format!(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = {table}"
        )),
        other => Err(unsupported(other)),
    }
}

/// Statement giving one row when `column` of `table` holds the id `person` somewhere.
fn holds_sql(
    backend: DbBackend,
    table: &str,
    column: &str,
    person: Uuid,
) -> Result<String, TestDatabaseError> {
    let (table, column) = (quoted(table, '"'), quoted(column, '"'));
    let (dashed, simple) = (person.hyphenated().to_string(), person.simple().to_string());
    // Chữ thường / hoa: so sau khi hạ về chữ thường. Byte: Postgres in `bytea` thành hex; SQLite (cột id là BLOB 16 byte)
    // thì `hex()`.
    let (text, bytes) = match backend {
        DbBackend::Sqlite => (format!("CAST({column} AS TEXT)"), format!("hex({column})")),
        DbBackend::Postgres => (format!("{column}::text"), format!("{column}::text")),
        other => return Err(unsupported(other)),
    };
    Ok(format!(
        "SELECT 'found' FROM {table} WHERE lower({text}) LIKE '%{dashed}%' \
         OR lower({text}) LIKE '%{simple}%' OR lower({bytes}) LIKE '%{simple}%' LIMIT 1"
    ))
}

#[cfg(test)]
mod tests {
    use sea_orm::ConnectionTrait as _;

    use super::*;
    use crate::TestDatabase;

    /// Tìm ra ID ở cột uuid, trong JSON và trong byte; không tính người khác, module khác, bảng event của kernel. Xoá rồi mà một
    /// job ghi lại thì vẫn thấy.
    #[tokio::test]
    async fn tim_id_cua_mot_nguoi_trong_moi_cot_cua_module() {
        TestDatabase::run(async |test| {
            let database = test.connect().await.unwrap();
            let connection = database.write();
            let bytes = match connection.get_database_backend() {
                DbBackend::Postgres => "bytea",
                _ => "blob",
            };
            let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
            for sql in [
                format!(
                    "CREATE TABLE scan_results (id uuid PRIMARY KEY, owner_id uuid, note text, raw {bytes})"
                ),
                "CREATE TABLE scan_events (id uuid PRIMARY KEY, payload text)".to_owned(),
                "CREATE TABLE scanner_results (id uuid PRIMARY KEY, owner_id uuid)".to_owned(),
            ] {
                connection.execute_unprepared(&sql).await.unwrap();
            }
            let backend = connection.get_database_backend();
            let insert = async |sql: &str, values: Vec<sea_orm::Value>| {
                let statement = autoxide_kernel::database::statement(backend, sql, values);
                connection.execute_raw(statement).await.unwrap();
            };
            let row = "INSERT INTO scan_results (id, owner_id, note, raw) VALUES ($1, $2, $3, $4)";
            let note = |id: Uuid| format!("{{\"by\":\"{}\"}}", id.to_string().to_uppercase());
            let full = |id: Uuid| {
                vec![Uuid::now_v7().into(), id.into(), note(id).into(), id.as_bytes().to_vec().into()]
            };
            insert(row, full(bob)).await;
            let event = "INSERT INTO scan_events (id, payload) VALUES ($1, $2)";
            insert(event, vec![Uuid::now_v7().into(), note(ada).into()]).await;
            let other = "INSERT INTO scanner_results (id, owner_id) VALUES ($1, $2)";
            insert(other, vec![Uuid::now_v7().into(), ada.into()]).await;
            let none = Vec::<String>::new();
            assert_eq!(left_of_person(connection, "scan", ada).await.unwrap(), none);

            insert(row, full(ada)).await;
            assert_eq!(
                left_of_person(connection, "scan", ada).await.unwrap(),
                ["scan_results.note", "scan_results.owner_id", "scan_results.raw"]
            );
            insert("DELETE FROM scan_results WHERE owner_id = $1", vec![ada.into()]).await;
            assert_eq!(left_of_person(connection, "scan", ada).await.unwrap(), none);
            assert_eq!(left_of_person(connection, "scan", bob).await.unwrap().len(), 3);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
