//! Hand-written SQL, for the few queries the builder cannot express (measured to be slow otherwise, data
//! rule). Named parameters `:name`; on a tenant handle the text must use `:tenant`, which the kernel binds.

use sea_orm::DbBackend;
use sea_orm::sea_query;

use super::handle::{Access as _, Handle};
use super::value::{DbValue, FromRow, Row};
use crate::error::Error;

mod lexer;
mod session;

/// Hand-written SQL built from a handle: `handle.sql("SELECT … WHERE tenant_id = :tenant AND day >= :from")
/// .bind("from", day).all::<(String, i64)>()`.
///
/// The SQL must run on both SQLite and Postgres. On a tenant handle the text must contain `:tenant` (bound
/// to the handle's tenant) — a **secondary** guard only: it reads the text, so it cannot tell a real filter
/// from `:tenant` in a comment. The tenant guarantee comes from the query builder; each use of `sql` needs a
/// measured reason and its own tenant-isolation test, and `cargo xtask check` counts the uses.
///
/// When the statement runs, the runtime tenant guard also requires, for **each**
/// use of a tenant table (every `FROM` / `JOIN`, subquery, `UNION` branch), its own `<alias or table>.tenant_id =
/// :tenant` (or an unqualified `tenant_id = :tenant`). Write the filter in exactly that shape: the guard refuses
/// equivalent forms it does not read, such as `tenant_id IN (:tenant)`, `tenant_id IS NOT DISTINCT FROM :tenant`,
/// or a filter only inside a `WITH … INSERT` it cannot match to the table.
///
/// One statement per call. As a secondary check that catches a module author's mistake early (not a security
/// boundary: the SQL text is written by module code, never taken from a caller), a statement that changes the
/// pooled connection's session or controls the transaction itself is refused: `SET` / `RESET`, `BEGIN` / `COMMIT`
/// / `ROLLBACK` / `SAVEPOINT`, `DO`, `CALL`, `DECLARE`, `CREATE TEMP`, SQLite `PRAGMA` / `ATTACH`, and functions
/// such as `set_config(…)`, session-level advisory locks (`pg_advisory_lock`…) or those that run SQL held in a
/// string (`query_to_xml`, `dblink`…). These are examples of what is refused, not a complete list: a function the
/// check does not know (an extension's, or one of the module's own) is not caught. Lock by name with
/// `Tx::lock_key`.
pub struct Sql<'h, H> {
    handle: &'h H,
    text: String,
    binds: Vec<(String, sea_query::Value)>,
    limit: Option<std::time::Duration>,
}

/// Hand-written SQL on every handle (`use autoxide_kernel::unstable::db::SqlQueries as _;`): the experimental
/// counterpart of [`Queries`](super::Queries), kept apart because the text of a statement is not checked by the
/// compiler the way the query builder is.
pub trait SqlQueries: Handle + Sized {
    /// Hand-written SQL with named parameters (`:name`); see [`Sql`].
    fn sql(&self, text: &str) -> Sql<'_, Self> {
        Sql::new(self, text)
    }
}

impl<H: Handle> SqlQueries for H {}

impl<'h, H: Handle> Sql<'h, H> {
    pub(crate) fn new(handle: &'h H, text: &str) -> Self {
        Sql { handle, text: text.to_owned(), binds: Vec::new(), limit: None }
    }

    /// Binds `:name` to `value`.
    #[must_use]
    pub fn bind(mut self, name: &str, value: impl DbValue) -> Self {
        self.binds.push((name.to_owned(), value.into_value().0));
        self
    }

    /// Stops the query when it runs longer than `limit`, or when the caller stops waiting: the database ends it
    /// (Postgres `statement_timeout`, SQLite interrupt) and [`all`](Self::all) returns an error with code
    /// `db.query_timeout` (`QUERY_TIMEOUT`). For reads on a read handle only; on a write transaction `all` fails.
    /// Use it for queries whose cost depends on what a caller sends (public search).
    #[must_use]
    // Kernel không dùng; module gọi qua `crate::unstable::db` — tắt feature `unstable` thì không ai gọi.
    #[cfg_attr(not(feature = "unstable"), allow(dead_code))]
    pub fn within(mut self, limit: std::time::Duration) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Runs a query; every row read as `Out` (a tuple).
    pub async fn all<Out: FromRow>(self) -> Result<Vec<Out>, Error> {
        let connection = self.handle.connection();
        let statement = self.render(connection.backend())?;
        let rows = match self.limit {
            Some(limit) => connection.all_within(statement, limit).await?,
            None => connection.all(statement).await?,
        };
        rows.iter().map(|row| Out::from_row(&Row(row))).collect()
    }

    /// Runs a statement that returns no rows; the number of rows changed.
    pub async fn execute(self) -> Result<u64, Error> {
        let connection = self.handle.connection();
        let statement = self.render(connection.backend())?;
        connection.execute(statement).await
    }

    fn render(&self, backend: DbBackend) -> Result<sea_orm::Statement, Error> {
        let (sql, values) =
            render_text(&self.text, self.handle.access().tenant(), &self.binds, backend)?;
        // Kiểm trên văn bản ĐÃ thay tham số, đúng thứ database nhận: `$:tenant` thành `$$1`, mở chuỗi `$$…$$`
        // mà văn bản gốc không có.
        session::refuse_session_changes(&sql, backend)?;
        Ok(crate::database::statement(backend, sql, values))
    }
}

// Đổi `:tên` thành `$1…` (Postgres) hay `?` (SQLite) theo thứ tự xuất hiện. `::` (ép kiểu của Postgres)
// không phải tham số; chú thích, chuỗi và tên trong nháy chép nguyên (`'mailto:info'` không phải tham số `:info`,
// `:tenant` trong chú thích không tính là lọc theo khách).
fn render_text(
    text: &str,
    tenant: Option<uuid::Uuid>,
    binds: &[(String, sea_query::Value)],
    backend: DbBackend,
) -> Result<(String, Vec<sea_query::Value>), Error> {
    let mut sql = String::with_capacity(text.len());
    let mut values = Vec::new();
    let mut saw_tenant = false;
    let characters: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if let Some((_, end)) = lexer::literal(&characters, index, backend) {
            sql.extend(&characters[index..end]);
            index = end;
            continue;
        }
        let character = characters[index];
        let previous = index.checked_sub(1).map(|i| characters[i]);
        let next = characters.get(index + 1).copied();
        let starts_name = next.is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if character != ':' || previous == Some(':') || next == Some(':') || !starts_name {
            sql.push(character);
            index += 1;
            continue;
        }
        let mut name = String::new();
        index += 1;
        while let Some(&c) = characters.get(index) {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                index += 1;
            } else {
                break;
            }
        }
        let value = if name == "tenant" {
            saw_tenant = true;
            match tenant {
                Some(tenant) => sea_query::Value::from(tenant),
                None => {
                    return Err(Error::internal("`:tenant` in SQL on a handle without a tenant"));
                }
            }
        } else {
            match binds.iter().find(|(bound, _)| *bound == name) {
                Some((_, value)) => value.clone(),
                None => {
                    return Err(Error::internal(format!("SQL parameter `:{name}` is not bound")));
                }
            }
        };
        values.push(value);
        match backend {
            DbBackend::Postgres => sql.push_str(&format!("${}", values.len())),
            _ => sql.push('?'),
        }
    }
    if tenant.is_some() && !saw_tenant {
        return Err(Error::internal(
            "hand-written SQL on a tenant handle must filter with `:tenant`",
        ));
    }
    Ok((sql, values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tham_so_co_ten_va_ep_kieu_postgres() {
        let binds = vec![("from".to_owned(), sea_query::Value::from(3_i64))];
        let tenant = Some(uuid::Uuid::nil());
        let text = "SELECT a::text FROM t WHERE tenant_id = :tenant AND n >= :from AND m = :from";
        let (sql, values) = render_text(text, tenant, &binds, DbBackend::Postgres).unwrap();
        assert_eq!(sql, "SELECT a::text FROM t WHERE tenant_id = $1 AND n >= $2 AND m = $3");
        assert_eq!(values.len(), 3);
        let (sql, _) = render_text(text, tenant, &binds, DbBackend::Sqlite).unwrap();
        assert_eq!(sql, "SELECT a::text FROM t WHERE tenant_id = ? AND n >= ? AND m = ?");
    }

    // Chữ trong chuỗi, chú thích, tên trong nháy không phải tham số; `:tenant` trong chú thích không thay cho bộ lọc.
    #[test]
    fn khong_thay_tham_so_trong_chuoi_va_chu_thich() {
        let tenant = Some(uuid::Uuid::nil());
        let binds = vec![("from".to_owned(), sea_query::Value::from(3_i64))];
        let text = "SELECT 'mailto:info', \"a:b\" FROM t -- :nothing\n WHERE tenant_id = :tenant AND n >= :from";
        for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
            let (sql, values) = render_text(text, tenant, &binds, backend).unwrap();
            assert!(
                sql.contains("'mailto:info'")
                    && sql.contains("\"a:b\"")
                    && sql.contains("-- :nothing"),
                "{sql}"
            );
            assert_eq!(values.len(), 2, "{sql}");
        }
        let (sql, _) =
            render_text("SELECT $q$ :x $q$, :from", None, &binds, DbBackend::Postgres).unwrap();
        assert_eq!(sql, "SELECT $q$ :x $q$, $1");
        assert!(
            render_text(
                "SELECT 1 FROM t /* tenant_id = :tenant */",
                tenant,
                &[],
                DbBackend::Sqlite
            )
            .is_err()
        );
    }

    #[test]
    fn thieu_tenant_hay_thieu_tham_so_la_loi() {
        let tenant = Some(uuid::Uuid::nil());
        assert!(render_text("SELECT 1 FROM t", tenant, &[], DbBackend::Sqlite).is_err());
        assert!(
            render_text(
                "SELECT 1 FROM t WHERE x = :x AND tenant_id = :tenant",
                tenant,
                &[],
                DbBackend::Sqlite
            )
            .is_err()
        );
        assert!(
            render_text("SELECT 1 FROM t WHERE tenant_id = :tenant", None, &[], DbBackend::Sqlite)
                .is_err()
        );
        assert!(render_text("SELECT 1 FROM t", None, &[], DbBackend::Sqlite).is_ok());
    }
}
