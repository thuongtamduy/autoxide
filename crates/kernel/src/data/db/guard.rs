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
//! not beside an unbracketed `OR`, not under `NOT`, not inside a larger expression; in a `LEFT JOIN`'s `ON` only for
//! the joined table. Only the handle's tenant may be written into `tenant_id`. What it cannot read surely is refused:
//! `RIGHT` / `FULL` joins, joins nested without brackets, a schema-qualified tenant table, a string where a name goes,
//! SQLite named parameters or `?NNN` mixed with `?`, several statements, Postgres `U&"…"`, `REPLACE INTO` — write
//! such SQL another way. What it does not claim: it reads the SQL text, not a parsed tree. Module code runs in the same
//! process and is trusted; the guard stops mistakes, not a hostile module.

use std::collections::BTreeSet;
use std::sync::{OnceLock, PoisonError, RwLock};

use sea_orm::sea_query::Value;
use sea_orm::{DbBackend, Statement};
use uuid::Uuid;

use crate::error::Error;

mod tokens;
use tokens::{Token, tokens};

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
    "for",
    "from",
    "full",
    "group",
    "having",
    "in",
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
        // SQLite đọc chuỗi ở chỗ tên (`'bảng'`, `SET 'tenant_id' = …`): chuỗi trùng tên bảng khách hay `tenant_id`.
        let named = matches!(token, Token::Text(text)
            if backend == DbBackend::Sqlite && (text == "tenant_id" || registered.contains(text.as_str())));
        let text = matches!(token, Token::Text(_));
        // `INSERT OR REPLACE` / `REPLACE INTO` (SQLite): xoá dòng trùng khoá của bất kỳ khách nào trước khi chèn.
        let replace = name_at(index) == Some("replace") && name_at(index + 1) == Some("into");
        if *token == Token::Unsafe || (text && table_position) || named || replace {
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
        let into = index.checked_sub(1).and_then(name_at) == Some("into");
        let mut next = index + 1;
        if name_at(next) == Some("as") {
            next += 1;
        }
        let binding = match name_at(next) {
            Some(alias) if !NOT_ALIAS.contains(&alias) && !registered.contains(alias) => {
                alias.to_owned()
            }
            _ => name.clone(),
        };
        references.push(Reference { table: name.clone(), binding, into, at: index });
    }
    if references.is_empty() {
        return None;
    }
    let is_tenant = |index: usize| matches!(values.get(index), Some(Value::Uuid(Some(value))) if *value == tenant);
    // Mỗi vế `tenant_id = <tham số của khách>` (hay đảo hai vế), với tên gắn ở trước dấu chấm nếu có.
    // Mỗi vế lọc gắn với khối truy vấn của nó (câu chính, hay một subquery / CTE trong ngoặc): chỉ tính cho lần dùng
    // bảng trong cùng khối — tên gắn trùng ở khối khác, hay vế lọc bảng ngoài viết trong subquery, không tính.
    let mut qualified: Vec<(String, usize)> = Vec::new();
    let mut unqualified: Vec<usize> = Vec::new();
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
    let do_update = do_update_at.is_some();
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
        // `excluded.tenant_id` chỉ lọc được bảng đích của upsert, ghi rõ tên gắn.
        if excluded && qualifier.is_none_or(|qualifier| qualifier == "excluded") {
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
        let after_ok = match tokens.get(last + 1) {
            None | Some(Token::Close) => true,
            Some(Token::Name(word)) => {
                word == "and"
                    || CLAUSE.contains(&word.as_str())
                    || AFTER_FILTER.contains(&word.as_str())
            }
            _ => false,
        };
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
            (Some(qualifier), _) => qualified.push((qualifier.to_owned(), block)),
            (None, Some(_)) => {}
            (None, None) => unqualified.push(block),
        }
    }
    for reference in &references {
        if reference.into {
            // Bảng đích của `INSERT`: ghi cột `tenant_id` với giá trị của khách — với `VALUES`, đúng ở vị trí của
            // cột đó trong MỌI dòng.
            if !insert_fits(reference) {
                return Some(reference.table.clone());
            }
            if !do_update {
                continue;
            }
        }
        let block = scope.block[reference.at];
        if let Some(found) = qualified
            .iter()
            .position(|(qualifier, at)| *qualifier == reference.binding && *at == block)
        {
            qualified.swap_remove(found);
        } else if let Some(found) = unqualified.iter().position(|at| *at == block) {
            unqualified.swap_remove(found);
        } else {
            return Some(reference.table.clone());
        }
    }
    None
}

/// Where each token sits: its query block (the statement, or a subquery / CTE body in brackets), whether a
/// `tenant_id = ?` there can filter its block (it stands in that block's `WHERE` / `ON` / `HAVING`, with no `OR`
/// beside it nor `NOT` before any bracket around it up to the block), whether that place is a `HAVING`, and, inside
/// the `ON` of an outer join, the name of the one table that `ON` filters (the joined table of a `LEFT JOIN`, the
/// single table on the left of a `RIGHT JOIN`, none for a `FULL JOIN`).
struct Scopes {
    block: Vec<usize>,
    filters: Vec<bool>,
    having: Vec<bool>,
    outer_on: Vec<Option<String>>,
    /// `(block, name)` for each `GROUP BY <name>.tenant_id` item.
    grouped: Vec<(usize, String)>,
    /// The statement has joins the guard cannot read surely: nested without brackets (`a JOIN b JOIN c ON … ON …`),
    /// or a `RIGHT JOIN` whose left side is not a single table.
    right_or_full: bool,
}

// Từ khoá mở một mệnh đề mới cùng tầng: ranh giới khi tìm `OR` cạnh một vế lọc, và nơi `ON` của phép nối kết thúc.
const CLAUSE: &[&str] = &[
    "select",
    "from",
    "where",
    "on",
    "having",
    "group",
    "order",
    "limit",
    "returning",
    "union",
    "intersect",
    "except",
    "window",
    "join",
    "left",
    "right",
    "full",
    "inner",
    "cross",
    "natural",
    "set",
    "do",
    "values",
];

// Từ đứng được ngay sau một vế lọc ngoài các từ mở mệnh đề: `FOR UPDATE`, `OFFSET`, `FETCH`.
const AFTER_FILTER: &[&str] = &["for", "offset", "fetch"];

// Từ mở một khối truy vấn ngay sau ngoặc mở: `(SELECT …`, `AS (DELETE …` của CTE.
const BLOCK: &[&str] = &["select", "insert", "update", "delete", "with", "values"];

fn scopes(tokens: &[Token]) -> Scopes {
    let name = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let block_open = |open: usize| name(open + 1).is_some_and(|word| BLOCK.contains(&word));
    // Từ của `CLAUSE` thật sự mở mệnh đề: không phải `IS DISTINCT FROM`, hàm `left(…)` / `right(…)`.
    let opens_clause = |index: usize| {
        let Some(word) = name(index) else { return false };
        CLAUSE.contains(&word)
            && !(word == "from" && index.checked_sub(1).and_then(name) == Some("distinct"))
            && !(matches!(word, "left" | "right") && tokens.get(index + 1) == Some(&Token::Open))
    };
    // `WHERE` ngay sau `ON CONFLICT (…)` (trước `DO`) chọn index, không lọc dòng.
    let conflict_where = |index: usize| {
        name(index) == Some("where")
            && index.checked_sub(1).is_some_and(|close| {
                tokens.get(close) == Some(&Token::Close)
                    && (0..close)
                        .rev()
                        .find(|&open| tokens[open] == Token::Open)
                        .is_some_and(|open| open.checked_sub(1).and_then(name) == Some("conflict"))
            })
    };
    let mut depth = Vec::with_capacity(tokens.len());
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(tokens.len());
    let mut block = Vec::with_capacity(tokens.len());
    let mut opens: Vec<usize> = Vec::new();
    let mut close_of = std::collections::BTreeMap::new();
    let mut blocks: Vec<usize> = vec![0];
    for (index, token) in tokens.iter().enumerate() {
        if *token == Token::Close {
            if let Some(open) = opens.pop() {
                close_of.insert(open, index);
                if block_open(open) {
                    blocks.pop();
                }
            }
            // Ngoặc đóng thuộc nhóm của ngoặc mở của nó.
            parent.push(opens.last().copied());
            depth.push(opens.len());
            block.push(blocks.last().copied().unwrap_or(0));
            continue;
        }
        parent.push(opens.last().copied());
        depth.push(opens.len());
        block.push(blocks.last().copied().unwrap_or(0));
        if *token == Token::Open {
            opens.push(index);
            if block_open(index) {
                blocks.push(index + 1);
            }
        }
        // Mỗi vế của UNION / INTERSECT / EXCEPT là một khối riêng (số khác mọi số của ngoặc mở).
        if matches!(name(index), Some("union" | "intersect" | "except"))
            && let Some(last) = blocks.last_mut()
        {
            *last = tokens.len() + index + 1;
        }
    }
    // Mệnh đề: dãy token cùng tầng giữa hai từ mở mệnh đề (hay ngoặc), với từ đã mở nó.
    let mut clause_of = vec![0_usize; tokens.len()];
    let mut clause_word: Vec<Option<&str>> = vec![None];
    let mut open_clause: Vec<usize> = vec![0];
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => {
                // Ngoặc mở thuộc mệnh đề bên ngoài; phần trong ngoặc là một nhóm mới.
                clause_of[index] = open_clause.last().copied().unwrap_or(0);
                clause_word.push(None);
                open_clause.push(clause_word.len() - 1);
                continue;
            }
            Token::Close => {
                open_clause.pop();
            }
            _ if opens_clause(index) => {
                clause_word.push(if conflict_where(index) {
                    Some("conflict")
                } else {
                    name(index)
                });
                if let Some(last) = open_clause.last_mut() {
                    *last = clause_word.len() - 1;
                }
            }
            _ => {}
        }
        clause_of[index] = open_clause.last().copied().unwrap_or(0);
    }
    let with_or: std::collections::BTreeSet<usize> = (0..tokens.len())
        .filter(|&index| name(index) == Some("or"))
        .map(|index| clause_of[index])
        .collect();
    // Vế lọc tính được: đi ra từng lớp ngoặc tới đầu khối — không lớp nào có `OR`, không `NOT` trước ngoặc nào; tới
    // tầng của khối thì phải đứng trong `WHERE` / `ON` / `HAVING` (không phải danh sách chọn, ORDER BY…).
    // Từ mở mệnh đề ở tầng của khối mà vế lọc đứng trong, khi vế đứng một mình tới đó; `None` khi không.
    let place = |index: usize| -> Option<&str> {
        let mut at = index;
        loop {
            if with_or.contains(&clause_of[at]) {
                return None;
            }
            match parent[at] {
                Some(open) if !block_open(open) => {
                    // Nhóm ngoặc chứa vế lọc cũng phải đứng một mình (không `NOT (…)`, `(…) IS NOT TRUE`).
                    let before = match open.checked_sub(1).map(|i| &tokens[i]) {
                        Some(Token::Open) => true,
                        Some(Token::Name(word)) => {
                            matches!(word.as_str(), "where" | "on" | "and" | "having")
                        }
                        _ => false,
                    };
                    let after = match close_of.get(&open).and_then(|close| tokens.get(close + 1)) {
                        None | Some(Token::Close) => true,
                        Some(Token::Name(word)) => {
                            word == "and"
                                || CLAUSE.contains(&word.as_str())
                                || AFTER_FILTER.contains(&word.as_str())
                        }
                        _ => false,
                    };
                    if !before || !after {
                        return None;
                    }
                    at = open;
                }
                _ => break,
            }
        }
        clause_word.get(clause_of[at]).copied().flatten()
    };
    let places: Vec<Option<&str>> = (0..tokens.len()).map(place).collect();
    // `HAVING` lọc nhóm, không lọc dòng: chỉ tính khi nhóm theo chính cột đó (`problem` xét `grouped`).
    let filters =
        places.iter().map(|word| matches!(word, Some("where" | "on" | "having"))).collect();
    let having = places.iter().map(|word| *word == Some("having")).collect();
    // `GROUP BY` của mỗi khối: các mục đúng dạng `<tên gắn>.tenant_id` (tách bằng dấu phẩy cùng tầng).
    let mut grouped = Vec::new();
    for index in 0..tokens.len() {
        if !(name(index) == Some("group") && name(index + 1) == Some("by")) {
            continue;
        }
        let mut at = index + 2;
        let mut item: Vec<&Token> = Vec::new();
        loop {
            let ends = at >= tokens.len()
                || depth[at] < depth[index]
                || (depth[at] == depth[index] && (opens_clause(at) || tokens[at] == Token::Comma));
            if ends {
                if let [Token::Name(qualifier), Token::Dot, Token::Name(column)] = item.as_slice()
                    && column == "tenant_id"
                {
                    grouped.push((block[index], qualifier.clone()));
                }
                item.clear();
                if at >= tokens.len() || tokens[at] != Token::Comma || depth[at] != depth[index] {
                    break;
                }
            } else {
                item.push(&tokens[at]);
            }
            at += 1;
        }
    }
    let mut right_or_full = false;
    // Vế trái của `… RIGHT [OUTER] JOIN` (`right` ở `before`, `JOIN` ở `join`) khi nó là MỘT bảng hay bảng dẫn xuất
    // đứng ngay sau `FROM` cùng tầng: tên gắn của nó (alias, hay tên bảng). `None` khi vế trái là phép nối khác, danh
    // sách bảng, tên có schema… (không đọc chắc được bảng nào bị lọc).
    let left_side = |join: usize, before: usize| -> Option<String> {
        let from =
            (0..before).rev().find(|&at| depth[at] == depth[join] && name(at) == Some("from"))?;
        let mut at = from + 1;
        let table = if tokens.get(at) == Some(&Token::Open) {
            at = close_of.get(&at)? + 1;
            None
        } else {
            let table = name(at).filter(|word| !NOT_ALIAS.contains(word))?;
            at += 1;
            Some(table)
        };
        if name(at) == Some("as") {
            at += 1;
        }
        let alias = if at < before {
            let alias = name(at).filter(|word| !NOT_ALIAS.contains(word))?;
            at += 1;
            Some(alias)
        } else {
            None
        };
        (at == before).then_some(())?;
        alias.or(table).map(str::to_owned)
    };
    // `ON` ở `on` của một phép nối ngoài: mỗi token tới hết `ON` (mệnh đề kế cùng tầng, đóng ngoặc ra ngoài) chỉ lọc
    // được bảng gắn tên `joined`.
    let mark_on = |outer_on: &mut Vec<Option<String>>, on: usize, joined: String| {
        let mut at = on + 1;
        while at < tokens.len()
            && depth[at] >= depth[on]
            && !(depth[at] == depth[on] && opens_clause(at))
        {
            outer_on[at] = Some(joined.clone());
            at += 1;
        }
    };
    // `ON` của LEFT JOIN: tên gắn của bảng ngay sau `JOIN` (hay của bảng dẫn xuất `JOIN (…) x`).
    let mut outer_on = vec![None; tokens.len()];
    let mut pending_join: Option<usize> = None;
    for (index, _) in tokens.iter().enumerate() {
        if name(index) == Some("join") {
            let mut before = index.saturating_sub(1);
            if name(before) == Some("outer") {
                before = before.saturating_sub(1);
            }
            // RIGHT JOIN: vế trái phải là một bảng (xét ở `ON` của nó dưới đây).
            if name(before) == Some("right") && left_side(index, before).is_none() {
                right_or_full = true;
            }
            // Phép nối trước (cùng tầng) chưa có `ON` / `USING`: nối lồng không ngoặc, `ON` sau thuộc phép nối nào
            // không đọc chắc được.
            if pending_join.is_some_and(|join| depth[join] == depth[index]) {
                right_or_full = true;
            }
            pending_join = (!matches!(name(before), Some("cross" | "natural"))).then_some(index);
        }
        if matches!(name(index), Some("on" | "using"))
            && pending_join.is_some_and(|join| depth[join] == depth[index])
        {
            pending_join = None;
        }
        if name(index) != Some("on") || name(index + 1) == Some("conflict") {
            continue;
        }
        let Some(join) =
            (0..index).rev().find(|&at| depth[at] == depth[index] && name(at) == Some("join"))
        else {
            continue;
        };
        let mut before = join.saturating_sub(1);
        if name(before) == Some("outer") {
            before = before.saturating_sub(1);
        }
        let side = match name(before) {
            // RIGHT JOIN giữ mọi dòng của bảng bên phải: vế lọc trong ON chỉ lọc bảng duy nhất bên trái.
            Some("right") => Some(left_side(join, before).unwrap_or_default()),
            // FULL JOIN giữ mọi dòng của cả hai bên: vế lọc trong ON không lọc bảng nào (lọc ở WHERE).
            Some("full") => Some(String::new()),
            Some("left") => None,
            _ => continue,
        };
        if let Some(joined) = side {
            mark_on(&mut outer_on, index, joined);
            continue;
        }
        // Bảng hay bảng dẫn xuất sau `JOIN`, rồi alias (có thể có `AS`).
        let mut alias = join + 1;
        let table = if tokens.get(alias) == Some(&Token::Open) {
            while alias < index
                && !(tokens.get(alias) == Some(&Token::Close) && depth[alias] == depth[join])
            {
                alias += 1;
            }
            None
        } else {
            name(alias)
        };
        alias += 1;
        if name(alias) == Some("as") {
            alias += 1;
        }
        let joined = match name(alias) {
            Some(alias_name) if alias < index && !NOT_ALIAS.contains(&alias_name) => {
                Some(alias_name)
            }
            _ => table,
        };
        // Không xác định được bảng nối: không vế lọc nào trong ON này được tính (tên rỗng không trùng tên gắn nào).
        mark_on(&mut outer_on, index, joined.unwrap_or("").to_owned());
    }
    Scopes { block, filters, having, outer_on, grouped, right_or_full }
}

// Với mỗi token: có phải dấu `=` của một phép gán trong `SET` (cùng độ sâu ngoặc với `SET`, tới WHERE / FROM /
// RETURNING / hết câu hay đóng ngoặc ra ngoài) không. Subquery trong `SET` sâu hơn nên lọc trong nó vẫn được tính.
fn assignments(tokens: &[Token]) -> Vec<bool> {
    let mut marks = vec![false; tokens.len()];
    let mut depth = 0_usize;
    let mut set_at: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                if set_at == Some(depth) {
                    set_at = None;
                }
                depth = depth.saturating_sub(1);
            }
            Token::Name(name) if name == "set" => set_at = Some(depth),
            // `IS DISTINCT FROM` là phép so sánh trong giá trị, không kết thúc vùng `SET`.
            Token::Name(name)
                if set_at == Some(depth)
                    && ["where", "from", "returning"].contains(&name.as_str())
                    && !(name == "from"
                        && matches!(index.checked_sub(1).and_then(|i| tokens.get(i)), Some(Token::Name(d)) if d == "distinct")) =>
            {
                set_at = None;
            }
            Token::Equals if set_at == Some(depth) => marks[index] = true,
            _ => {}
        }
    }
    marks
}

// `INSERT INTO t (…, tenant_id, …)` với tên bảng ở `table_at`: vị trí của cột `tenant_id` trong danh sách cột, và
// chỉ số token ngay sau danh sách. `None` khi không có danh sách cột hay không có cột `tenant_id`.
fn insert_column(tokens: &[Token], table_at: usize) -> Option<(usize, usize)> {
    let mut index = table_at + 1;
    // `INSERT INTO t AS n (…)` của Postgres.
    if matches!(tokens.get(index), Some(Token::Name(name)) if name == "as") {
        index += 2;
    }
    if tokens.get(index) != Some(&Token::Open) {
        return None;
    }
    let mut column = None;
    let mut position = 0;
    index += 1;
    loop {
        match tokens.get(index)? {
            Token::Close => break,
            Token::Comma => position += 1,
            Token::Name(name) if name == "tenant_id" => column = Some(position),
            _ => {}
        }
        index += 1;
    }
    Some((column?, index + 1))
}

// `INSERT INTO t (…, tenant_id, …) SELECT …`: phần chọn ở vị trí cột `tenant_id` phải là tham số của khách, hay
// `x.tenant_id` với `x` là tên gắn của một bảng khách ở `FROM` / `JOIN` của chính vế SELECT đó (cùng tầng ngoặc; mỗi
// lần dùng bảng đó đã phải lọc theo khách, xét riêng). Dạng khác (cột không ghi bảng, biểu thức, bảng không phải của
// khách, `UNION` / `INTERSECT` / `EXCEPT` thêm vế, `INSERT` không có danh sách cột): từ chối.
fn insert_select_fits(
    tokens: &[Token],
    table_at: usize,
    references: &[Reference],
    is_tenant: impl Fn(usize) -> bool,
) -> bool {
    let word = |index: usize, words: &[&str]| matches!(tokens.get(index), Some(Token::Name(name)) if words.contains(&name.as_str()));
    let Some((column, start)) = insert_column(tokens, table_at) else { return false };
    if !word(start, &["select"]) {
        return false;
    }
    // Độ sâu ngoặc tương đối của mỗi token từ `select`; hết vế khi đóng ngoặc ra ngoài.
    let mut depth = 0_isize;
    let mut level = Vec::new();
    for token in &tokens[start..] {
        if *token == Token::Close {
            depth -= 1;
        }
        level.push(depth);
        if *token == Token::Open {
            depth += 1;
        }
    }
    let at = |index: usize| level.get(index - start).copied().unwrap_or(-1);
    let end = (start..tokens.len()).find(|&index| at(index) < 0).unwrap_or(tokens.len());
    if (start..end).any(|index| at(index) == 0 && word(index, &["union", "intersect", "except"])) {
        return false;
    }
    let mut index = start + 1;
    if word(index, &["all"]) {
        index += 1;
    } else if word(index, &["distinct"]) {
        index += 1;
        // `DISTINCT ON (…)` của Postgres.
        if word(index, &["on"]) && tokens.get(index + 1) == Some(&Token::Open) {
            index += 2;
            while index < end && at(index) > 0 {
                index += 1;
            }
            index += 1;
        }
    }
    // Phần chọn ở vị trí `column` (tách bằng dấu phẩy cùng tầng), tới `FROM` / `WHERE` / hết vế.
    let (mut position, mut part) = (0_usize, Vec::<&Token>::new());
    let mut from = None;
    while index < end {
        let token = &tokens[index];
        if at(index) == 0 {
            if word(index, &["from", "where", "group", "order", "limit", "on", "returning"]) {
                from = word(index, &["from"]).then_some(index);
                break;
            }
            if *token == Token::Comma {
                position += 1;
                index += 1;
                continue;
            }
        }
        if position == column {
            part.push(token);
        }
        index += 1;
    }
    // Bảng khách ở `FROM` / `JOIN` của vế này: cùng tầng, sau `FROM`, trước `WHERE` / hết vế.
    let read_here = |binding: &str| {
        let Some(from) = from else { return false };
        let stop = (from..end)
            .find(|&index| {
                at(index) == 0 && word(index, &["where", "group", "order", "limit", "returning"])
            })
            .unwrap_or(end);
        references.iter().any(|reference| {
            !reference.into
                && reference.at > from
                && reference.at < stop
                && at(reference.at) == 0
                && reference.binding == binding
        })
    };
    match part.as_slice() {
        [Token::Placeholder(value)] => is_tenant(*value),
        [Token::Name(qualifier), Token::Dot, Token::Name(name)] => {
            name == "tenant_id" && read_here(qualifier)
        }
        _ => false,
    }
}

// Câu có `SET` (UPDATE, `DO UPDATE`): không vế `tenant_id = X` nào được đặt `tenant_id` khác khách của handle. Mọi vế
// `tenant_id = X` phải có X là tham số gắn khách (phép gán thì X đứng một mình), hay `excluded.tenant_id` trong `DO
// UPDATE` của một upsert duy nhất mà phần INSERT ghi đúng khách; gán theo bộ (`SET (…, tenant_id) = …`) bị từ chối.
// Xét cả vế không phải phép gán: nếu việc tách vùng `SET` sai, một phép gán bị coi là lọc vẫn không lọt.
fn set_problem(
    tokens: &[Token],
    references: &[Reference],
    assignments: &[bool],
    bound_at: &impl Fn(usize) -> bool,
    single_upsert: bool,
) -> Option<String> {
    let name_at = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let sets =
        tokens.iter().filter(|token| matches!(token, Token::Name(name) if name == "set")).count();
    if sets == 0 {
        return None;
    }
    let first = || references.first().map_or_else(|| "tenant_id".to_owned(), |r| r.table.clone());
    let column_at = |index: usize| name_at(index) == Some("tenant_id");
    let do_update_at = tokens.windows(2).position(
        |pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"),
    );
    let ends = |at: usize| match tokens.get(at) {
        None | Some(Token::Comma | Token::Close) => true,
        Some(Token::Name(name)) => ["where", "from", "returning"].contains(&name.as_str()),
        _ => false,
    };
    for (index, token) in tokens.iter().enumerate() {
        // Gán theo bộ: `(…, tenant_id, …) = …`.
        if *token == Token::Close && tokens.get(index + 1) == Some(&Token::Equals) {
            let mut depth = 0_usize;
            for back in (0..=index).rev() {
                match &tokens[back] {
                    Token::Close => depth += 1,
                    Token::Open => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    Token::Name(name) if name == "tenant_id" => return Some(first()),
                    _ => {}
                }
            }
        }
        if *token != Token::Equals || index == 0 || !column_at(index - 1) {
            continue;
        }
        let own_tenant = bound_at(index + 1) && (!assignments[index] || ends(index + 2));
        // Vế lọc (không phải phép gán) so cột với cột: `tenant_id = g.tenant_id` không ghi gì.
        let column_pair = !assignments[index]
            && matches!(tokens.get(index + 1), Some(Token::Name(_)))
            && tokens.get(index + 2) == Some(&Token::Dot)
            && column_at(index + 3);
        if column_pair {
            continue;
        }
        let excluded = single_upsert
            && do_update_at.is_some_and(|at| at < index)
            && assignments[index]
            && name_at(index + 1) == Some("excluded")
            && tokens.get(index + 2) == Some(&Token::Dot)
            && column_at(index + 3)
            && ends(index + 4);
        if !own_tenant && !excluded {
            return Some(first());
        }
    }
    None
}

// Câu là MỘT upsert (`INSERT … ON CONFLICT … DO UPDATE`, một `SET` duy nhất) mà phần INSERT ghi đúng khách ở mọi dòng:
// `excluded.tenant_id` của nó là khách của handle.
fn single_upsert(
    tokens: &[Token],
    references: &[Reference],
    insert_fits: &impl Fn(&Reference) -> bool,
) -> bool {
    let sets =
        tokens.iter().filter(|token| matches!(token, Token::Name(name) if name == "set")).count();
    let do_update = tokens
        .windows(2)
        .any(|pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"));
    let mut inserts = references.iter().filter(|reference| reference.into);
    match (inserts.next(), inserts.next()) {
        (Some(insert), None) => do_update && sets == 1 && insert_fits(insert),
        _ => false,
    }
}

// `INSERT INTO t (…, tenant_id, …) VALUES (…), (…)`: chỉ số tham số ở vị trí cột `tenant_id` của từng dòng (`None`
// khi chỗ đó không phải một tham số). `None` cả hàm khi câu không có dạng đó (`INSERT … SELECT`, thiếu danh sách cột).
fn insert_tenant_values(tokens: &[Token], table_at: usize) -> Option<Vec<Option<usize>>> {
    let (column, mut index) = insert_column(tokens, table_at)?;
    if !matches!(tokens.get(index), Some(Token::Name(name)) if name == "values") {
        return None;
    }
    index += 1;
    let mut rows = Vec::new();
    while tokens.get(index) == Some(&Token::Open) {
        // Một dòng: các phần tách bằng dấu phẩy ở độ sâu 1.
        let (mut depth, mut position, mut parts) = (1_usize, 0_usize, Vec::<Vec<&Token>>::new());
        parts.push(Vec::new());
        index += 1;
        while depth > 0 {
            let token = tokens.get(index)?;
            match token {
                Token::Open => depth += 1,
                Token::Close => depth -= 1,
                Token::Comma if depth == 1 => {
                    position += 1;
                    parts.push(Vec::new());
                }
                _ => {}
            }
            if depth > 0
                && !(depth == 1 && *token == Token::Comma)
                && let Some(part) = parts.get_mut(position)
            {
                part.push(token);
            }
            index += 1;
        }
        rows.push(match parts.get(column).map(Vec::as_slice) {
            Some([Token::Placeholder(value)]) => Some(*value),
            _ => None,
        });
        if tokens.get(index) == Some(&Token::Comma) {
            index += 1;
        }
    }
    // Sau các dòng chỉ được là hết câu, `ON CONFLICT …` hay `RETURNING …`: không `UNION` / `SELECT` thêm dòng.
    match tokens.get(index) {
        None => Some(rows),
        Some(Token::Name(name)) if name == "on" || name == "returning" => Some(rows),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
