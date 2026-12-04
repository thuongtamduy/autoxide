//! Hand-written SQL, for the few queries the builder cannot express (measured to be slow otherwise, data
//! rule). Named parameters `:name`; on a tenant handle the text must use `:tenant`, which the kernel binds.

use sea_orm::DbBackend;
use sea_orm::sea_query;

use super::handle::{Access as _, Handle};
use super::value::{DbValue, FromRow, Row};
use crate::error::Error;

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
/// A statement that changes the connection's session or controls the transaction itself is refused on every
/// handle: `SET` / `RESET`, `BEGIN` / `COMMIT` / `ROLLBACK` / `SAVEPOINT`, `DO`, `CALL`, SQLite `PRAGMA` / `ATTACH`,
/// and `set_config(…)` or session-level advisory locks (`pg_advisory_lock`, `pg_try_advisory_lock`,
/// `pg_advisory_unlock`). Connections go back to a shared pool; lock by name with `Tx::lock_key`.
pub struct Sql<'h, H> {
    handle: &'h H,
    text: String,
    binds: Vec<(String, sea_query::Value)>,
    limit: Option<std::time::Duration>,
}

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
    /// (Postgres `statement_timeout`, SQLite interrupt) and [`all`](Self::all) returns
    /// [`QUERY_TIMEOUT`](super::QUERY_TIMEOUT). For reads on a read handle only; on a write transaction `all`
    /// fails. Use it for queries whose cost depends on what a caller sends (public search).
    #[must_use]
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
        refuse_session_changes(&self.text)?;
        let (sql, values) =
            render_text(&self.text, self.handle.access().tenant(), &self.binds, backend)?;
        Ok(crate::database::statement(backend, sql, values))
    }
}

// Câu mở đầu bằng các từ này đổi trạng thái của PHIÊN (kết nối của pool, dùng lại cho người khác) hay tự điều khiển
// transaction: `SET default_transaction_read_only = off` gỡ lớp chỉ đọc, `BEGIN` / `COMMIT` phá transaction của handle,
// `DO` / `CALL` chạy được cả hai bên trong; SQLite: `PRAGMA query_only = 0` gỡ lớp chỉ đọc của pool đọc, `ATTACH` gắn
// thêm file vào kết nối. SQL viết tay chỉ để đọc / ghi dữ liệu nên không cần chúng.
const SESSION_KEYWORDS: [&str; 21] = [
    "pragma",
    "attach",
    "detach",
    "set",
    "reset",
    "begin",
    "start",
    "commit",
    "end",
    "rollback",
    "abort",
    "savepoint",
    "release",
    "discard",
    "listen",
    "unlisten",
    "prepare",
    "deallocate",
    "load",
    "do",
    "call",
];

// Hàm đổi phiên ở bất kỳ đâu trong câu: `set_config(…, false)` như `SET`; advisory lock cấp phiên (`pg_advisory_lock`,
// `pg_try_advisory_lock`, cả bản `_shared`) giữ khoá trên kết nối sau khi câu xong, và `pg_advisory_unlock*` nhả khoá
// cấp phiên của người khác. Bản cấp transaction (`pg_advisory_xact_lock`) không chứa các chuỗi này nên vẫn dùng được.
const SESSION_FUNCTIONS: [&str; 4] =
    ["set_config", "pg_advisory_lock", "pg_try_advisory_lock", "pg_advisory_unlock"];

// Chốt của `db.sql`: từ chối câu đổi trạng thái phiên hay tự điều khiển transaction (xem hai hằng trên). Đọc văn bản
// sau khi bỏ chú thích và chuỗi trong nháy, xét đầu mỗi câu (tách theo `;`).
fn refuse_session_changes(text: &str) -> Result<(), Error> {
    let code = strip_comments_and_literals(text).to_ascii_lowercase();
    let refused = |what: &str| {
        Error::internal(format!(
            "hand-written SQL may not change the session or control the transaction (`{what}`); \
             use the handle's own transaction and `lock_key` instead"
        ))
    };
    for statement in code.split(';') {
        let first = statement
            .trim_start_matches(|c: char| c.is_whitespace() || c == '(')
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or_default();
        if SESSION_KEYWORDS.contains(&first) {
            return Err(refused(first));
        }
    }
    match SESSION_FUNCTIONS.iter().find(|function| code.contains(*function)) {
        Some(function) => Err(refused(function)),
        None => Ok(()),
    }
}

// Thay chú thích (`--…`, `/*…*/`) và nội dung trong nháy (`'…'`, `"…"`, `$tag$…$tag$` của Postgres) bằng dấu cách:
// từ khoá trong chuỗi hay chú thích không bị tính, từ khoá ẩn trong chú thích cũng không lọt.
fn strip_comments_and_literals(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        let next = characters.get(index + 1).copied();
        if character == '-' && next == Some('-') {
            while index < characters.len() && characters[index] != '\n' {
                index += 1;
            }
            out.push(' ');
        } else if character == '/' && next == Some('*') {
            index += 2;
            while index < characters.len()
                && !(characters[index] == '*' && characters.get(index + 1) == Some(&'/'))
            {
                index += 1;
            }
            index += 2;
            out.push(' ');
        } else if character == '\'' {
            // `''` trong chuỗi là nháy thoát: vòng ngoài gặp lại nháy mở và bỏ tiếp phần sau — cùng kết quả.
            index += 1;
            while index < characters.len() && characters[index] != '\'' {
                index += 1;
            }
            index += 1;
            out.push(' ');
        } else if character == '"' {
            // Tên trong nháy kép (`"pg_advisory_lock"(1)` vẫn gọi được hàm): giữ nguyên để xét, chỉ không đọc `--`,
            // `'` bên trong như chú thích hay chuỗi.
            out.push(character);
            index += 1;
            while index < characters.len() && characters[index] != '"' {
                out.push(characters[index]);
                index += 1;
            }
            if index < characters.len() {
                out.push('"');
                index += 1;
            }
        } else if character == '$'
            && let Some(tag) = dollar_tag(&characters[index..])
        {
            let close: Vec<char> = tag.chars().collect();
            index += close.len();
            while index < characters.len() && !characters[index..].starts_with(&close) {
                index += 1;
            }
            index += close.len();
            out.push(' ');
        } else {
            out.push(character);
            index += 1;
        }
    }
    out
}

// `$tag$` (hay `$$`) ở đầu `rest`, nếu có. `$1` (tham số đã đổi) không phải: thẻ không mở đầu bằng chữ số.
fn dollar_tag(rest: &[char]) -> Option<String> {
    let mut tag = String::from("$");
    for (position, &c) in rest.iter().enumerate().skip(1) {
        if c == '$' {
            tag.push('$');
            return Some(tag);
        }
        if !(c.is_ascii_alphabetic() || c == '_' || (position > 1 && c.is_ascii_digit())) {
            return None;
        }
        tag.push(c);
    }
    None
}

// Đổi `:tên` thành `$1…` (Postgres) hay `?` (SQLite) theo thứ tự xuất hiện. `::` (ép kiểu của Postgres)
// không phải tham số.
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

    #[test]
    fn chan_cau_doi_phien_va_dieu_khien_transaction() {
        let refused = [
            "SET default_transaction_read_only = off",
            "  set local statement_timeout = 0",
            "SELECT 1; SET search_path = public",
            "/* x */ RESET ALL",
            "BEGIN",
            "commit",
            "START TRANSACTION READ WRITE",
            "DO $$ BEGIN PERFORM 1; END $$",
            "CALL p()",
            "PRAGMA query_only = 0",
            "ATTACH DATABASE 'x.db' AS x",
            "SELECT set_config('default_transaction_read_only', 'off', false)",
            "SELECT pg_advisory_lock(1)",
            "SELECT PG_TRY_ADVISORY_LOCK_SHARED(:k)",
            "SELECT pg_catalog.pg_advisory_unlock_all()",
            "SELECT \"pg_advisory_lock\"(1)",
            "(SET x = 1)",
        ];
        for text in refused {
            assert!(refuse_session_changes(text).is_err(), "{text}");
        }
        let allowed = [
            "SELECT 1 FROM t WHERE tenant_id = :tenant",
            "UPDATE t SET a = 1 WHERE tenant_id = :tenant",
            "INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = excluded.a",
            "SELECT pg_advisory_xact_lock(1)",
            "SELECT pg_try_advisory_xact_lock(1)",
            "SELECT 'SET x = 1; pg_advisory_lock(1)' -- set_config\n",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "SELECT $1::text, \"settings\" FROM t",
            "SELECT $q$ set_config $q$",
        ];
        for text in allowed {
            assert!(refuse_session_changes(text).is_ok(), "{text}");
        }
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
