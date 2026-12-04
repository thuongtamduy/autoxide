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
/// The statement must not change the state of the connection itself, which goes back to a pool shared by every
/// request: `SET` (except `SET LOCAL`, `SET TRANSACTION` and `SET CONSTRAINTS`, which last until the end of the
/// transaction), `RESET`, `DISCARD`, `PREPARE` / `DEALLOCATE` / `EXECUTE`, `LISTEN`, `LOAD`, `DO`, `CALL`,
/// `DECLARE`, transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`…), temporary objects (`CREATE TEMP …`),
/// SQLite `PRAGMA` / `ATTACH` / `DETACH`, `set_config(…)` and session-level advisory locks (`pg_advisory_lock`, use
/// `pg_advisory_xact_lock`) are refused before anything is sent, on every handle.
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
        if let Some(word) = session_change(&self.text, backend) {
            tracing::error!(word = %word, "hand-written SQL changes the connection's session; refused");
            return Err(Error::internal(format!(
                "hand-written SQL must not change the connection's session (`{word}`): the connection goes back to \
                 a pool every request shares. Use `SET LOCAL` inside a write transaction, or \
                 `pg_advisory_xact_lock`"
            )));
        }
        let (sql, values) =
            render_text(&self.text, self.handle.access().tenant(), &self.binds, backend)?;
        Ok(crate::database::statement(backend, sql, values))
    }
}

// Câu viết tay đổi trạng thái của PHIÊN (kết nối) thay vì dữ liệu: kết nối về pool vẫn mang trạng thái đó và câu của
// người khác chạy tiếp trên nó. `SET default_transaction_read_only = off` gỡ chốt chỉ đọc của pool đọc; advisory lock
// cấp phiên (`pg_advisory_lock`) giữ khoá tới khi kết nối đóng; `DISCARD` / `DEALLOCATE` xoá prepared statement sqlx
// đang giữ; `BEGIN` / `COMMIT` viết tay phá transaction của handle; `PRAGMA` / `ATTACH` đổi kết nối SQLite (kết nối
// ghi duy nhất); `DO` / `CALL` chạy mã tuỳ ý (kể cả `SET` trong thân); bảng / trigger `TEMP` và cursor `WITH HOLD`
// (`DECLARE`) sống trên kết nối sau commit. Chặn trên MỌI handle: trong `Tx`, `SET` không `LOCAL` vẫn sống sau commit.
// `SET LOCAL` / `SET TRANSACTION` / `SET CONSTRAINTS` chỉ sống tới hết transaction đang mở; `pg_advisory_xact_lock` thả
// khi transaction kết thúc. `set_config(…)` bị chặn cả bản cấp transaction (đối số thứ ba `true`): không đọc đối số,
// dùng `SET LOCAL`. Chỉ đọc chữ câu (bỏ chuỗi, comment) như chốt chặn khách: chặn nhầm lẫn của module tin cậy, không
// chặn module cố ý vượt (SQL động trong hàm).
const SESSION_STATEMENTS: &[&str] = &[
    "set",
    "reset",
    "discard",
    "listen",
    "unlisten",
    "prepare",
    "deallocate",
    "execute",
    "load",
    "begin",
    "start",
    "commit",
    "end",
    "rollback",
    "abort",
    "savepoint",
    "release",
    "pragma",
    "attach",
    "detach",
    "do",
    "call",
    "declare",
];

// Sau `SET`: phần chỉ sống tới hết transaction (`SET LOCAL x`, `SET TRANSACTION …`, `SET CONSTRAINTS …`). Không tính
// tên GUC trùng chữ (`SET "local".x`, theo sau là dấu chấm).
const TRANSACTION_SET: &[&str] = &["local", "transaction", "constraints"];
const SESSION_FUNCTIONS: &[&str] = &[
    "set_config",
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_try_advisory_lock_shared",
];

// Từ khoá đầu câu (của mỗi câu, sau `;`) hay tên hàm đổi trạng thái phiên đầu tiên trong `text`; `None` khi không có.
fn session_change(text: &str, backend: DbBackend) -> Option<String> {
    use super::guard::Token;
    let tokens = super::guard::tokens(text, backend);
    let mut head = true;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Semicolon => head = true,
            // `(SELECT …)`: từ khoá đầu nằm sau ngoặc.
            Token::Open if head => {}
            Token::Name(name) => {
                let word = name.as_str();
                if head {
                    head = false;
                    let scoped = word == "set"
                        && matches!(tokens.get(index + 1), Some(Token::Name(next)) if TRANSACTION_SET.contains(&next.as_str()))
                        && tokens.get(index + 2) != Some(&Token::Dot);
                    if SESSION_STATEMENTS.contains(&word) && !scoped {
                        return Some(name.clone());
                    }
                    // `CREATE [GLOBAL | LOCAL] TEMP[ORARY] …`: bảng / view / trigger tạm của kết nối.
                    let temporary = word == "create"
                        && tokens[index + 1..].iter().take(2).any(|token| {
                            matches!(token, Token::Name(next) if next == "temp" || next == "temporary")
                        });
                    if temporary {
                        return Some("create temp".to_owned());
                    }
                }
                if SESSION_FUNCTIONS.contains(&word) {
                    return Some(name.clone());
                }
            }
            _ => head = false,
        }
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

    // Câu đổi trạng thái phiên bị chặn ở đầu mỗi câu và ở tên hàm; chữ trong chuỗi / comment, `UPDATE … SET`,
    // `SET LOCAL`, khoá cấp transaction thì không.
    #[test]
    fn cau_doi_trang_thai_phien_bi_chan() {
        for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
            let refused = [
                ("SET default_transaction_read_only = off", "set"),
                ("set session characteristics as transaction read write", "set"),
                ("  -- note\n  SET ROLE admin", "set"),
                ("SELECT 1; SET search_path = x", "set"),
                ("RESET ALL", "reset"),
                ("DISCARD ALL", "discard"),
                ("DEALLOCATE ALL", "deallocate"),
                ("BEGIN", "begin"),
                ("COMMIT", "commit"),
                ("SELECT 1; COMMIT", "commit"),
                ("PRAGMA foreign_keys = OFF", "pragma"),
                ("ATTACH DATABASE 'x.db' AS x", "attach"),
                ("SELECT pg_advisory_lock(1)", "pg_advisory_lock"),
                ("SELECT pg_catalog.pg_try_advisory_lock(1, 2)", "pg_try_advisory_lock"),
                ("SELECT \"pg_advisory_lock_shared\"(1)", "pg_advisory_lock_shared"),
                ("SELECT set_config('default_transaction_read_only', 'off', false)", "set_config"),
                ("(SELECT set_config('a.b', 'c', false))", "set_config"),
                ("DO 'BEGIN SET default_transaction_read_only = off; END'", "do"),
                ("CALL reset_everything()", "call"),
                ("DECLARE c CURSOR WITH HOLD FOR SELECT 1", "declare"),
                ("CREATE TEMP TABLE x (a int)", "create temp"),
                ("CREATE GLOBAL TEMPORARY TABLE x (a int)", "create temp"),
                ("CREATE TEMP TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END", "create temp"),
                ("SET \"local\".x = 1", "set"),
            ];
            for (text, word) in refused {
                assert_eq!(session_change(text, backend).as_deref(), Some(word), "{text}");
            }
            let allowed = [
                "SELECT 1",
                "UPDATE t SET a = 1 WHERE tenant_id = :tenant",
                "INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = 2",
                "SET LOCAL statement_timeout = 1000",
                "SELECT pg_advisory_xact_lock(1)",
                "SELECT 'SET x = 1; pg_advisory_lock(1)' AS text",
                "SELECT 1 -- BEGIN\n",
                "SELECT name FROM pragma_table_info('t')",
                "WITH x AS (SELECT 1) SELECT * FROM x",
                "SELECT 1 /* COMMIT */",
                "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
                "SET CONSTRAINTS ALL DEFERRED",
                "SET LOCAL a.b = 1",
                "CREATE TABLE x_temp (a int)",
            ];
            for text in allowed {
                assert_eq!(session_change(text, backend), None, "{text}");
            }
        }
    }

    // Postgres: chuỗi `E'…'` có `\'`, dollar-quote, comment lồng không giấu được hàm / từ khoá đầu câu; nội dung của
    // chúng (dữ liệu) cũng không bị đọc như SQL.
    #[test]
    fn dang_chuoi_va_comment_rieng_cua_postgres() {
        let postgres = DbBackend::Postgres;
        let refused = [
            (
                "SELECT E'\\'', set_config('default_transaction_read_only', 'off', false)",
                "set_config",
            ),
            ("SELECT $$'$$, set_config('x', 'y', false), '$$'", "set_config"),
            ("SELECT $a$ ' $a$, pg_advisory_lock(1)", "pg_advisory_lock"),
            ("/* /* */ SELECT 1 */ SET default_transaction_read_only = off", "set"),
        ];
        for (text, word) in refused {
            assert_eq!(session_change(text, postgres).as_deref(), Some(word), "{text}");
        }
        let allowed = [
            "SELECT E'SET x; pg_advisory_lock(1)'",
            "SELECT $$ SET x = 1; pg_advisory_lock(1) $$",
            "SELECT $tag$ $$ COMMIT $$ $tag$",
            "SELECT 1 /* outer /* inner */ COMMIT */",
            "SELECT $1",
        ];
        for text in allowed {
            assert_eq!(session_change(text, postgres), None, "{text}");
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
