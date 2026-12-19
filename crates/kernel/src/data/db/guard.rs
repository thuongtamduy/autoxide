//! Runtime tenant guard: every statement a tenant handle (`tenant.db()`) sends
//! to the database is checked first. A statement that touches a tenant table must filter that table by the
//! handle's tenant (`tenant_id = <the tenant>`), or, for an `INSERT`, write `tenant_id` with the tenant bound.
//! A statement that does not is refused before it reaches the database: the caller gets an internal error,
//! the log names the table, and the metric `kernel_tenant_guard_blocked_total` counts it.
//!
//! The query builder of `db` already adds the filter, so for its statements the guard is a second line. It is
//! the only line for the statements of kernel functions that take a handle (`Executor`) and for
//! hand-written SQL (`handle.sql(…)`), whose text the kernel cannot build itself.
//!
//! What the guard catches: a forgotten or misplaced filter (the bug class the source lint `tenant-scope` looks for),
//! on both databases, at run time, whatever way the statement was built. A filter counts only in the `WHERE` / `ON`
//! of the same query block (a subquery, a CTE body and each `UNION` part are blocks of their own), standing alone:
//! not beside an unbracketed `OR`, not under `NOT`, not inside a larger expression, not cast to a type other than
//! `uuid`; in an outer join's `ON` only for the table whose rows are not kept (`LEFT JOIN`: the joined table; `RIGHT
//! JOIN`: the single table on its left; `FULL JOIN`: none); in `HAVING` only with `GROUP BY` that same
//! `<name>.tenant_id`; `t.tenant_id = excluded.tenant_id` in the `DO UPDATE` of an upsert that writes the tenant.
//! The `ON` of `DISTINCT ON` filters nothing. Quoted names keep their case on Postgres (`"N"` is not `n`). Only the
//! handle's tenant may be written into `tenant_id`. What it cannot read surely is refused: a `RIGHT JOIN` whose left
//! side is not one table, joins nested without brackets, a schema-qualified tenant table, a string where a name goes,
//! SQLite named parameters or `?NNN` mixed with `?`, several statements, Postgres `U&"…"`, `REPLACE INTO` — write
//! such SQL another way; so is a string or dollar-quoted text naming a tenant table (SQL run dynamically), a Postgres
//! `DO` block, `UPDATE OR REPLACE`, a NUL character, and anything unreadable right after a tenant table or its alias
//! (a quoted keyword, `*`, a column list `AS n(…)`). Names are split as the databases split them (characters outside
//! ASCII belong to names). It assumes Postgres' default `standard_conforming_strings = on`, and does not see SQL
//! assembled at run time from several strings (`'notes_' || 'note'`, `format(…)`). What it does not claim: it reads the SQL text, not a parsed tree. Module code runs in the same
//! process and is trusted; the guard stops mistakes, not a hostile module.

use std::collections::BTreeSet;
use std::sync::{OnceLock, PoisonError, RwLock};

use sea_orm::sea_query::Value;
use sea_orm::{DbBackend, Statement};
use uuid::Uuid;

use crate::error::Error;

mod scopes;
mod tokens;
mod writes;
use scopes::{ends_filter, scopes};
use tokens::{Token, tokens};
use writes::{assignments, insert_select_fits, insert_tenant_values, set_problem, single_upsert};

// Sổ bảng cấp khách của tiến trình: bảng của mọi record `scope = tenant` mà module khai (`Manifest::records`, ghi khi
// dựng `Modules`), cộng mọi bảng có cột `tenant_id` trong schema thật trừ bảng control-plane (ghi ở
// `Modules::check_records`, sau migration); chỉ thêm. Đọc ở mỗi câu của handle theo khách — khoá đọc rẻ.
static TENANT_TABLES: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();

fn tenant_tables() -> &'static RwLock<BTreeSet<String>> {
    TENANT_TABLES.get_or_init(|| RwLock::new(BTreeSet::new()))
}

/// Records `tables` as tenant tables (called when the modules are built, from the declared records).
pub(crate) fn register_tenant_tables<T: Into<String>>(tables: impl IntoIterator<Item = T>) {
    let mut set = tenant_tables().write().unwrap_or_else(PoisonError::into_inner);
    set.extend(tables.into_iter().map(Into::into));
}

/// Registers every table of the live schema of `database` that has a `tenant_id` column as a tenant table, except
/// the control-plane tables modules declare: the guard then covers the tables of modules not moved to `db` records
/// yet, and the kernel's own tenant tables. Called by `Modules::check_records` once the migrations are applied.
pub(crate) async fn register_live_tenant_tables(
    database: &crate::database::Database,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ chưa có bảng vừa migration thì bảng đó
    // lọt khỏi sổ — chốt chặn để câu thiếu lọc khách trên nó đi qua.
    let connection = database.fresh_connection();
    let backend = connection.get_database_backend();
    let sql = match backend {
        DbBackend::Sqlite => {
            "SELECT m.name AS name FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND p.name = 'tenant_id'"
        }
        DbBackend::Postgres => {
            "SELECT table_name::text AS name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND column_name = 'tenant_id'"
        }
        other => return Err(format!("unsupported database {other:?}")),
    };
    let rows = connection
        .query_all_raw(crate::database::statement(backend, sql, Vec::<Value>::new()))
        .await
        .map_err(|error| error.to_string())?;
    let mut tables = Vec::new();
    for row in &rows {
        let name = row.try_get::<String>("", "name").map_err(|error| error.to_string())?;
        if !super::check::is_control_plane(&name) {
            tables.push(name.to_ascii_lowercase());
        }
    }
    register_tenant_tables(tables);
    Ok(())
}

/// Checks `statement` before a handle of tenant `tenant` runs it; `Err` (internal) when it touches a tenant
/// table without the tenant filter. No tenant (control plane, all tenants): nothing to check.
pub(crate) fn check(tenant: Option<Uuid>, statement: &Statement) -> Result<(), Error> {
    let Some(tenant) = tenant else {
        return Ok(());
    };
    let registered = tenant_tables().read().unwrap_or_else(PoisonError::into_inner);
    if registered.is_empty() {
        return Ok(());
    }
    let values: &[Value] = statement.values.as_ref().map_or(&[], |values| values.0.as_slice());
    match problem(&statement.sql, values, statement.db_backend, tenant, &registered) {
        None => Ok(()),
        Some(table) => {
            drop(registered);
            metrics::counter!("kernel_tenant_guard_blocked_total").increment(1);
            // Chữ câu có tham số `?`/`$n`, không có giá trị: ghi log được, giúp tìm câu thiếu lọc.
            let sql: String = statement.sql.chars().take(400).collect();
            tracing::error!(
                table = %table,
                sql = %sql,
                "a statement on a tenant handle touches a tenant table without filtering by the tenant; refused"
            );
            Err(Error::internal(format!(
                "statement on a tenant handle reads or writes `{table}` without `tenant_id = <tenant>`; \
                 build it with the `db` query builder or add the tenant filter: {sql}"
            )))
        }
    }
}

/// Checks `statement` before a handle of `ControlPlane::tenant` runs it (`control_plane_rows`): it must not touch a
/// tenant table that is not a declared control-plane table — the tenant's own tables are in the tenant's database,
/// whatever filter the statement carries. Covers what the query builder does not build: hand-written SQL,
/// kernel functions through `Executor`.
pub(crate) fn check_control_plane(
    control_plane_rows: bool,
    statement: &Statement,
) -> Result<(), Error> {
    if !control_plane_rows {
        return Ok(());
    }
    let registered = tenant_tables().read().unwrap_or_else(PoisonError::into_inner);
    let outside =
        tokens(&statement.sql, statement.db_backend).into_iter().find_map(|token| match token {
            Token::Name(name)
                if registered.contains(&name) && !super::check::is_control_plane(&name) =>
            {
                Some(name)
            }
            _ => None,
        });
    drop(registered);
    match outside {
        None => Ok(()),
        Some(table) => {
            metrics::counter!("kernel_tenant_guard_blocked_total").increment(1);
            tracing::error!(table = %table, "a statement on a control-plane tenant handle touches a tenant table; refused");
            Err(super::record::outside_control_plane(&table))
        }
    }
}

// Từ không bao giờ là alias của bảng (từ khoá có thể đứng ngay sau tên bảng).
const NOT_ALIAS: &[&str] = &[
    "all",
    "and",
    "as",
    "asc",
    "by",
    "case",
    "conflict",
    "cross",
    "default",
    "delete",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "exists",
    "fetch",
    "for",
    "from",
    "full",
    "group",
    "having",
    "in",
    "indexed",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "lateral",
    "left",
    "limit",
    "natural",
    "not",
    "nulls",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "returning",
    "right",
    "select",
    "set",
    "tablesample",
    "then",
    "union",
    "update",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
];

// Từ đứng được ngay sau một bảng (và tên gắn của nó).
const AFTER_TABLE: &[&str] = &[
    "cross",
    "default",
    "except",
    "fetch",
    "for",
    "full",
    "group",
    "having",
    "inner",
    "intersect",
    "join",
    "left",
    "limit",
    "natural",
    "offset",
    "on",
    "order",
    "returning",
    "right",
    "select",
    "set",
    "union",
    "using",
    "values",
    "where",
    "window",
];

/// One place a tenant table is used as a table (not as the qualifier of a column).
struct Reference {
    table: String,
    /// The name the statement filters it by: its alias, or the table's own name.
    binding: String,
    /// The target of `INSERT INTO`.
    into: bool,
    /// Index of the table's name among the tokens.
    at: usize,
}

// Bảng cấp khách đầu tiên mà câu chạm mà không lọc; `None` khi câu đạt. Đếm theo TỪNG LẦN bảng được dùng làm bảng
// (sau FROM / JOIN / UPDATE / INTO / USING, trong subquery, ở mỗi vế UNION…), không theo số bảng khác nhau: mỗi lần
// phải có một vế `<tên gắn>.tenant_id = <tham số của khách>` riêng (tên gắn = alias, hay chính tên bảng), hay một vế
// không ghi bảng `tenant_id = <tham số>` (mỗi vế như vậy chỉ dùng được cho một lần).
fn problem(
    sql: &str,
    values: &[Value],
    backend: DbBackend,
    tenant: Uuid,
    registered: &BTreeSet<String>,
) -> Option<String> {
    let tokens = tokens(sql, backend);
    let name_at = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    // Thứ chốt chặn không đọc chắc được: từ chối trước khi tìm bảng (tên bảng có thể nằm trong chính chỗ đó). Chuỗi ở
    // chỗ tên bảng (`FROM 'bảng'`, SQLite nhận) cũng vậy.
    for (index, token) in tokens.iter().enumerate() {
        let table_position = index.checked_sub(1).and_then(name_at).is_some_and(|word| {
            ["from", "join", "into", "update", "using", "table"].contains(&word)
        });
        // SQLite đọc chuỗi ở chỗ tên (`SET 'tenant_id' = …`). Chuỗi chứa tên bảng khách như một từ (cả hai
        // database): chỗ tên của SQLite, hay SQL chạy động trong chuỗi / dollar-quote (`query_to_xml('SELECT … FROM
        // bảng')`, `table_to_xml('bảng', …)`) mà chốt chặn không đọc.
        let named = matches!(token, Token::Text(text)
            if (backend == DbBackend::Sqlite && text == "tenant_id")
                || text
                    .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                    .any(|word| registered.contains(word)));
        let text = matches!(token, Token::Text(_));
        // `INSERT OR REPLACE` / `REPLACE INTO` / `UPDATE OR REPLACE` (SQLite): xoá dòng trùng khoá của bất kỳ khách
        // nào. `DO` (Postgres): khối lệnh chạy động.
        let replace = name_at(index) == Some("replace")
            && (name_at(index + 1) == Some("into")
                || (index.checked_sub(1).and_then(name_at) == Some("or")
                    && tokens.get(index + 1) != Some(&Token::Open)));
        let anonymous_block = index == 0 && name_at(index) == Some("do");
        if *token == Token::Unsafe
            || (text && table_position)
            || named
            || replace
            || anonymous_block
        {
            return Some("(statement the tenant guard cannot read)".to_owned());
        }
    }
    let mut references = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Token::Name(name) = token else { continue };
        // `"t"."cột"`: tên bảng làm tiền tố của cột, không phải một lần dùng bảng.
        if !registered.contains(name.as_str()) || tokens.get(index + 1) == Some(&Token::Dot) {
            continue;
        }
        // `schema.bảng`: tên bảng của khách có schema đứng trước — không đọc được là bảng đích hay bảng đọc, từ chối.
        if index.checked_sub(1).is_some_and(|before| tokens.get(before) == Some(&Token::Dot)) {
            return Some(name.clone());
        }
        // Bảng đứng ngay sau `(` (`FROM (notes_note n) x`, `ONLY (notes_note) x`, phép nối trong ngoặc): tên gắn sau
        // ngoặc che tên bên trong — không đọc chắc, từ chối.
        if index.checked_sub(1).is_some_and(|before| tokens.get(before) == Some(&Token::Open)) {
            return Some(name.clone());
        }
        let into = index.checked_sub(1).and_then(name_at) == Some("into");
        let mut next = index + 1;
        if name_at(next) == Some("as") {
            next += 1;
        }
        let binding = match name_at(next) {
            Some(alias) if !NOT_ALIAS.contains(&alias) && !registered.contains(alias) => {
                next += 1;
                alias.to_owned()
            }
            _ => name.clone(),
        };
        // Sau bảng (và tên gắn) là thứ không đọc chắc — tên trích dẫn trùng từ khoá, chuỗi, `*` (Postgres: cả bảng
        // con), danh sách đổi tên cột `AS n(id, tid)` (đổi tên `tenant_id`) — thì tên gắn đọc được có thể sai: từ chối.
        // Bảng đích của `INSERT` thì `(` là danh sách cột.
        // Chỉ nhận thứ đọc chắc: hết câu, dấu phẩy, ngoặc đóng, hay từ khoá mở mệnh đề / phép nối đã biết; từ khoá
        // khác (`TABLESAMPLE`, SQLite `INDEXED BY` / `NOT INDEXED`) có thể đã bị đọc nhầm làm tên gắn.
        let unreadable = match tokens.get(next) {
            None | Some(Token::Comma | Token::Close) => false,
            Some(Token::Open) => !into,
            Some(Token::Name(word)) => {
                // SQLite nhận `fetch`, `for`, `offset`, `default`, `window` làm tên gắn (`FROM t fetch, u`): thấy
                // dấu hiệu tên gắn (theo sau là dấu phẩy, ngoặc đóng, hết câu, hay từ đứng sau bảng) thì từ chối.
                let alias_like =
                    matches!(word.as_str(), "fetch" | "for" | "offset" | "default" | "window")
                        && match tokens.get(next + 1) {
                            None | Some(Token::Comma | Token::Close) => true,
                            Some(Token::Name(after)) => {
                                AFTER_TABLE.contains(&after.as_str())
                                    && !(word == "default" && after == "values")
                            }
                            _ => false,
                        };
                !AFTER_TABLE.contains(&word.as_str()) || alias_like
            }
            Some(_) => true,
        };
        if unreadable {
            return Some(name.clone());
        }
        references.push(Reference { table: name.clone(), binding, into, at: index });
    }
    if references.is_empty() {
        return None;
    }
    let is_tenant = |index: usize| matches!(values.get(index), Some(Value::Uuid(Some(value))) if *value == tenant);
    // Mỗi vế `tenant_id = <tham số của khách>` (hay đảo hai vế), với tên gắn ở trước dấu chấm nếu có.
    // Mỗi vế lọc gắn với khối truy vấn của nó (câu chính, hay một subquery / CTE trong ngoặc): chỉ tính cho lần dùng
    // bảng trong cùng khối — tên gắn trùng ở khối khác, hay vế lọc bảng ngoài viết trong subquery, không tính.
    // (tên gắn, khối, vị trí của `=`) / (khối, vị trí của `=`).
    let mut qualified: Vec<(String, usize, usize)> = Vec::new();
    let mut unqualified: Vec<(usize, usize)> = Vec::new();
    let scope = scopes(&tokens);
    // Phép nối không đọc chắc được (nối lồng không ngoặc, RIGHT JOIN mà vế trái không phải một bảng): từ chối.
    if scope.right_or_full {
        return references.first().map(|reference| reference.table.clone());
    }
    let column_at = |index: usize| name_at(index) == Some("tenant_id");
    let bound_at =
        |index: usize| matches!(tokens.get(index), Some(Token::Placeholder(i)) if is_tenant(*i));
    let assignments = assignments(&tokens);
    // `ON CONFLICT … DO UPDATE`: nhánh cập nhật chạm dòng đang có, nên cũng phải lọc khách.
    let do_update_at = tokens.windows(2).position(
        |pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"),
    );
    // `DO UPDATE` trong cùng khối với một lần dùng bảng (mỗi upsert của câu — câu chính, CTE — có `DO UPDATE` riêng):
    // vị trí của nó.
    let updates: Vec<usize> = tokens
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| {
            matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update")
        })
        .map(|(at, _)| at)
        .collect();
    let updates_in = |reference: &Reference| {
        updates.iter().copied().find(|at| scope.block[*at] == scope.block[reference.at])
    };
    // Bảng đích của `INSERT`: ghi cột `tenant_id` với giá trị của khách ở mọi dòng (đọc từ vị trí của chính
    // tham chiếu đó: một câu có thể có nhiều `INSERT`, vd trong CTE).
    let insert_fits = |reference: &Reference| match insert_tenant_values(&tokens, reference.at) {
        Some(values) => {
            !values.is_empty() && values.iter().all(|value| value.is_some_and(is_tenant))
        }
        None => insert_select_fits(&tokens, reference.at, &references, is_tenant),
    };
    let upsert = single_upsert(&tokens, &references, &insert_fits);
    if let Some(table) = set_problem(&tokens, &references, &assignments, &bound_at, upsert) {
        return Some(table);
    }
    // `excluded.tenant_id` trong `DO UPDATE … WHERE` của một upsert duy nhất mà phần INSERT ghi đúng khách ở mọi dòng:
    // chính là tham số của khách (dòng vừa đề nghị chèn), nên `t.tenant_id = excluded.tenant_id` lọc dòng đang có như
    // `t.tenant_id = <khách>`.
    let excluded_at = |index: usize| {
        upsert
            && do_update_at.is_some_and(|at| at < index)
            && name_at(index) == Some("excluded")
            && tokens.get(index + 1) == Some(&Token::Dot)
            && column_at(index + 2)
    };
    for (index, token) in tokens.iter().enumerate() {
        // `SET tenant_id = ?` của UPDATE / `DO UPDATE` là gán giá trị, không phải lọc.
        if *token != Token::Equals || index == 0 || assignments[index] {
            continue;
        }
        // Vế phải là `excluded.tenant_id` (upsert) thì vế kết thúc ở token thứ ba sau `=`.
        let excluded = column_at(index - 1) && excluded_at(index + 1);
        let column = if column_at(index - 1) && (bound_at(index + 1) || excluded) {
            Some(index - 1)
        } else if bound_at(index - 1) && column_at(index + 1) {
            Some(index + 1)
        } else {
            None
        };
        let Some(column) = column else { continue };
        let qualifier = column
            .checked_sub(2)
            .filter(|_| tokens.get(column - 1) == Some(&Token::Dot))
            .and_then(name_at);
        // `excluded.tenant_id` chỉ lọc được bảng đích của upsert, ghi rõ đúng tên gắn của nó, ở đúng khối của nó (WHERE
        // của `DO UPDATE`): trong subquery, `excluded` đã có thể là tên gắn khác (`single_upsert` từ chối cả câu khi
        // câu tự đặt tên `excluded`, đây là lớp thứ hai).
        if excluded
            && !references.iter().any(|reference| {
                reference.into
                    && qualifier == Some(reference.binding.as_str())
                    && scope.block[reference.at] == scope.block[index]
            })
        {
            continue;
        }
        // `NOT` ngay trước thì đảo nghĩa: không tính. Token đầu của vế: cột (cùng tên gắn trước nó) khi cột đứng
        // trước `=`, tham số khi đảo hai vế.
        let first = if column < index {
            column.saturating_sub(if qualifier.is_some() { 2 } else { 0 })
        } else {
            index - 1
        };
        // Vế phải đứng một mình giữa `WHERE` / `ON` / `AND` / `(` và `AND` / `)` / mệnh đề kế / hết câu: không là
        // một phần của biểu thức lớn hơn (`(tenant_id = ?) IS NOT TRUE`, `tenant_id = ? = 0`).
        let last = if excluded {
            index + 3
        } else if column < index {
            index + 1
        } else {
            column
        };
        let before_ok = match first.checked_sub(1).map(|at| &tokens[at]) {
            Some(Token::Open) => true,
            Some(Token::Name(word)) => matches!(word.as_str(), "where" | "on" | "and" | "having"),
            _ => false,
        };
        let after_ok = ends_filter(&tokens, last + 1);
        if !scope.filters[index] || !before_ok || !after_ok {
            continue;
        }
        let block = scope.block[index];
        // Trong `HAVING`: lọc nhóm, nên chỉ tính khi khối nhóm theo đúng cột đó, ghi rõ tên gắn (`GROUP BY n.tenant_id
        // … HAVING n.tenant_id = ?`): mọi dòng của nhóm có cùng khách. Không ghi tên gắn thì `tenant_id` có thể là alias
        // của một cột chọn (SQLite) — không tính.
        if scope.having[index]
            && !qualifier.is_some_and(|qualifier| {
                scope.grouped.iter().any(|(at, by)| *at == block && by == qualifier)
            })
        {
            continue;
        }
        match (qualifier, &scope.outer_on[index]) {
            // Trong `ON` của LEFT JOIN: chỉ lọc bảng được nối vào, không lọc bảng bên kia.
            (Some(qualifier), Some(joined)) if qualifier != joined => {}
            (Some(qualifier), _) => qualified.push((qualifier.to_owned(), block, index)),
            (None, Some(_)) => {}
            (None, None) => unqualified.push((block, index)),
        }
    }
    for reference in &references {
        if reference.into {
            // Bảng đích của `INSERT`: ghi cột `tenant_id` với giá trị của khách — với `VALUES`, đúng ở vị trí của
            // cột đó trong MỌI dòng.
            if !insert_fits(reference) {
                return Some(reference.table.clone());
            }
            if updates_in(reference).is_none() {
                continue;
            }
        }
        let block = scope.block[reference.at];
        // Upsert: phần SELECT của `INSERT … SELECT` và `DO UPDATE` cùng một khối, nhưng vế lọc của bảng đích (dòng đang
        // có mà `DO UPDATE` sửa) chỉ nằm sau `DO UPDATE`, của bảng khác chỉ trước đó.
        let side = |at: usize| match updates_in(reference) {
            Some(update) => (at > update) == reference.into,
            None => true,
        };
        if let Some(found) = qualified.iter().position(|(qualifier, at, place)| {
            *qualifier == reference.binding && *at == block && side(*place)
        }) {
            qualified.swap_remove(found);
        } else if let Some(found) =
            unqualified.iter().position(|(at, place)| *at == block && side(*place))
        {
            unqualified.swap_remove(found);
        } else {
            return Some(reference.table.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests;
