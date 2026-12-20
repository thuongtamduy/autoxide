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
//! of the same query block (a subquery, a CTE body and each `UNION` part are blocks of their own; a filter in an `ON`
//! or inside the brackets of a `FROM` item counts only for the tables of that join, from the start of its `FROM` item
//! up to the `ON`, since the databases do not let it see the others), standing alone:
//! not beside an unbracketed `OR`, not under `NOT`, not inside a larger expression (a `CASE … END`, the bounds of a
//! `BETWEEN`), not cast to a type other than `uuid`; in an outer join's `ON` only for the table whose rows are not kept
//! (`LEFT JOIN`: the joined table; `RIGHT JOIN`: the single table on its left; `FULL JOIN`: none), told by its place,
//! not its name (SQLite lets two `FROM` items share a name); in `HAVING` only
//! with `GROUP BY` that same `<name>.tenant_id`; `t.tenant_id = excluded.tenant_id` in the `DO UPDATE` of an upsert
//! that writes the tenant. The `ON` of `DISTINCT ON` filters nothing. Only the handle's tenant may be written into
//! `tenant_id`.
//!
//! It reads the forms of a filter that cannot match another tenant: the tenant's parameter alone, in brackets
//! (`($1)`), Postgres `CAST($1 AS uuid)` / `$1::uuid`, SQLite `==` and `COLLATE BINARY | NOCASE | RTRIM`; tenant tables
//! with Postgres `TABLESAMPLE`, SQLite `INDEXED BY` / `NOT INDEXED`, `ONLY (t) n`, inside the brackets of a `FROM`
//! item (`FROM (a n JOIN b g ON …)`), with quoted aliases equal to keywords (`"order"`). Names are split and compared
//! as the databases do: characters outside ASCII belong to names, quoted names keep their case on Postgres (`"N"` is not
//! `n`), Postgres cuts names to 63 bytes, a number ends where its digits end (`0or` is `0 or`), and an unquoted keyword
//! the database also takes as a name (Postgres `set`, `values`; SQLite `do`, `left`, `window`, `end`…) is read as the
//! keyword only where the keyword can stand.
//!
//! What it cannot read surely is refused — write such SQL another way: a `RIGHT JOIN` whose left side is not one table,
//! joins nested without brackets, a schema-qualified tenant table, a tenant table in other brackets or in the brackets
//! of a `FROM` item followed by an alias (`(a n) x`: the alias hides `n`), a string where a name goes, a string or
//! dollar-quoted text naming a tenant table (SQL run dynamically), a Postgres string `'…'` holding `\` (read
//! differently when the server sets `standard_conforming_strings = off`), SQLite named parameters or `?NNN` mixed with
//! `?`, several statements, Postgres `U&"…"`, `DO` blocks and `MERGE`, `REPLACE INTO` / `UPDATE OR REPLACE`, a NUL
//! character anywhere, an unquoted keyword-named column where the guard cannot tell keyword from name (Postgres `set`
//! outside `UPDATE … SET`: quote it), `ON conflict(…)` while a join waits for its `ON`, join words in a form other than
//! `[NATURAL] [INNER | CROSS | LEFT | RIGHT | FULL] [OUTER]`, `UNION` inside brackets that do not open a query block
//! (a subquery, a CTE body, or brackets whose first part is a bracketed block: `((SELECT …) UNION (SELECT …))`),
//! two `DO UPDATE` in one block, a tenant table after `IN`, and anything unreadable right after a tenant table or its
//! alias (`*`, a column list `AS n(…)` or `values (…)`, SQLite aliases `fetch` / `for` / `offset`, an unknown keyword).
//! Postgres `[…]` is read as brackets; every word after `.` is a name, never a keyword (`v.end`, `g.where`); a column
//! list naming `tenant_id` twice, and `*` / `v.*` / `(v).*` in the select list of `INSERT … SELECT` or in a `VALUES`
//! row (they expand to several columns), are refused, as are the Postgres functions and views that read every table
//! without naming one (`table_to_xml`, `schema_to_xml`, `database_to_xml`, `pg_stats`, `pg_statistic`), also written
//! with a schema (`pg_catalog.pg_stats`), the Postgres functions that run SQL given as a string, which may be a bound
//! parameter the guard does not read (`query_to_xml`, `cursor_to_xml`, `ts_stat`, `ts_rewrite`, `dblink`), the Postgres
//! functions that read data files, pages, WAL or logical decoding (`pg_read_file`, `get_raw_page`, `bt_page_items`,
//! `lo_import`, `pg_logical_slot_get_changes`, `pg_get_wal_block_info`…), the SQLite tables that hold samples or raw
//! pages of every table (`sqlite_stat1`…`sqlite_stat4`, `sqlite_dbpage`, `dbstat`), and two Postgres strings in a row
//! (joined across a line break). The SQLite "contains" index of a tenant table (`<table>_<column>_text`, FTS5, every
//! tenant's rows; its table read from the live schema, not guessed from the name) is read only in the exact form the
//! kernel's search builds (`guard/text_tables.rs`), never named in a string (`fts5vocab('x', …)`); its shadow tables
//! never. A CTE named like a tenant table is refused, as are the Postgres catalog views that count every tenant's rows
//! or show other sessions' statements (`pg_class`, `pg_stat_user_tables`, `pg_statio_*`, `pg_stat_activity`).
//!
//! Only `<name>.tenant_id = <tenant parameter>` (either side, forms above) is read as a filter: `IN ($1)`, `IS`,
//! `IS NOT DISTINCT FROM`, a bracketed column `(n.tenant_id) = $1`, `(SELECT $1)` and casts through other types are
//! not — write the plain form. A tenant table's name used as an alias of something else (a select-list column
//! `count(*) notes_note`), or as a word inside a string (`title = 'about notes_note'`, read as SQL run dynamically),
//! is refused: name it otherwise, or bind the string as a parameter. Escapes in a Postgres `E'…'` string are decoded
//! before the guard looks for a tenant table's name in it; an escape that is not one character is refused. Views with
//! a `tenant_id` column are tenant tables too. It does not see SQL assembled at run time from several strings
//! (`'notes_' || 'note'`, `format(…)`). What it does not claim: it reads the SQL text, not a parsed tree.
//! Module code runs in the same process and is trusted; the guard stops mistakes, not a hostile module.

use std::collections::BTreeSet;
use std::sync::{OnceLock, PoisonError, RwLock};

use sea_orm::sea_query::Value;
use sea_orm::{DbBackend, Statement};
use uuid::Uuid;

use crate::error::Error;

mod keywords;
mod operands;
mod scopes;
mod text_tables;
mod tokens;
mod writes;
use keywords::{AFTER_TABLE, NOT_ALIAS};
use operands::Operands;
use scopes::{Scopes, ends_filter, from_item_paren, on_reach, opens_block, scopes};
use tokens::{Token, tokens};
use writes::{assignments, insert_select_fits, insert_tenant_values, set_problem, single_upsert};

// Bảng trả về khi câu có thứ chốt chặn không đọc chắc được (không phải thiếu vế lọc của một bảng).
const UNREADABLE: &str = "(statement the tenant guard cannot read)";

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
             WHERE m.type IN ('table', 'view') AND p.name = 'tenant_id'"
        }
        DbBackend::Postgres => {
            // `pg_attribute` thay `information_schema.columns`: có cả materialized view.
            "SELECT c.relname::text AS name FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
             WHERE c.relnamespace = current_schema()::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
             AND a.attname = 'tenant_id' AND NOT a.attisdropped"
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
            // Postgres phân biệt chữ hoa / thường ở tên trích dẫn (`"Bảng"`), chốt chặn cũng giữ đúng chữ như database;
            // SQLite không phân biệt: hạ chữ như khi đọc câu.
            tables.push(if backend == DbBackend::Postgres {
                name
            } else {
                name.to_ascii_lowercase()
            });
        }
    }
    register_tenant_tables(tables);
    // Chỉ mục "contains" của SQLite (FTS5): bảng gốc đọc từ trigger kernel tạo, không đoán theo tên.
    if backend == DbBackend::Sqlite {
        let rows = connection
            .query_all_raw(crate::database::statement(
                backend,
                text_tables::SQLITE_INDEXES,
                Vec::<Value>::new(),
            ))
            .await
            .map_err(|error| error.to_string())?;
        let mut found = Vec::new();
        for row in &rows {
            let name = row.try_get::<String>("", "name").map_err(|error| error.to_string())?;
            let base = row.try_get::<String>("", "base").map_err(|error| error.to_string())?;
            found.push((name.to_ascii_lowercase(), base.to_ascii_lowercase()));
        }
        text_tables::register(found);
    }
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
            // Lỗi nói rõ phải sửa gì: câu không đọc được, hay thiếu vế lọc đọc được cho một bảng.
            Err(Error::internal(if table == UNREADABLE {
                format!(
                    "statement on a tenant handle uses SQL the tenant guard cannot read (a form it refuses, \
                     listed in the docs of `data/db/guard.rs`); write it another way or build it with the `db` \
                     query builder: {sql}"
                )
            } else {
                format!(
                    "statement on a tenant handle reads or writes `{table}` without a tenant filter the guard \
                     can read: give each use of `{table}` its own `<alias>.tenant_id = <tenant parameter>` standing \
                     alone in the `WHERE` / `ON` of its query block (an `INSERT` writes the tenant parameter into \
                     `tenant_id`), and avoid the forms the guard refuses (listed in the docs of \
                     `data/db/guard.rs`); or build it with the `db` query builder: {sql}"
                )
            }))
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
            // Cả tên sau dấu chấm (`public.bảng`: `Quoted`).
            Token::Name(name) | Token::Quoted(name)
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

// Tên (thường hay trong ngoặc) ở một token: tiền tố của cột, tên collation.
fn identifier(token: &Token) -> Option<&str> {
    match token {
        Token::Name(name) | Token::Quoted(name) => Some(name.as_str()),
        _ => None,
    }
}

// Tên gắn đọc được ở `index`: tên thường không phải từ khoá có thể đứng sau bảng, hay tên trong ngoặc (kể cả trùng từ
// khoá: `"order"`).
fn alias_at(tokens: &[Token], index: usize) -> Option<&str> {
    match tokens.get(index)? {
        Token::Name(name) if !NOT_ALIAS.contains(&name.as_str()) => Some(name.as_str()),
        Token::Quoted(name) => Some(name.as_str()),
        _ => None,
    }
}

// Thứ đứng ở `at`, ngay sau một bảng (và tên gắn của nó) hay sau ngoặc đóng của một mục `FROM` trong ngoặc, đọc chắc
// được: hết câu, dấu phẩy, ngoặc đóng, hay từ khoá mở mệnh đề / phép nối đã biết. Thứ khác — tên trích dẫn, chuỗi, `*`
// (Postgres: cả bảng con), danh sách đổi tên cột `AS n(id, tid)` (đổi tên `tenant_id`), từ khoá lạ — là một tên gắn
// chốt chặn không đọc được. Bảng đích của `INSERT` (`into`) thì `(` là danh sách cột.
fn readable_after(tokens: &[Token], at: usize, into: bool) -> bool {
    match tokens.get(at) {
        None | Some(Token::Comma | Token::Close) => true,
        Some(Token::Open) => into,
        Some(Token::Name(word)) => {
            // SQLite nhận `fetch`, `for`, `offset`, `default` làm tên gắn (`FROM t fetch, u`): thấy dấu hiệu tên gắn
            // (theo sau là dấu phẩy, ngoặc đóng, hết câu, hay từ đứng sau bảng) thì không đọc chắc.
            let alias_like = matches!(word.as_str(), "fetch" | "for" | "offset" | "default")
                && match tokens.get(at + 1) {
                    None | Some(Token::Comma | Token::Close) => true,
                    // SQLite `FROM t fetch NOT INDEXED` / `fetch INDEXED BY i`: cũng là tên gắn.
                    Some(Token::Name(after)) => {
                        (AFTER_TABLE.contains(&after.as_str())
                            && !(word == "default" && after == "values"))
                            || matches!(after.as_str(), "not" | "indexed")
                    }
                    _ => false,
                };
            AFTER_TABLE.contains(&word.as_str()) && !alias_like
        }
        Some(_) => false,
    }
}

// Tên ở `index` nằm trong danh sách `OF` của `FOR UPDATE` / `FOR SHARE` (cả `NO KEY UPDATE`, `KEY SHARE`).
fn lock_target(tokens: &[Token], index: usize) -> bool {
    let name_at = |at: usize| match tokens.get(at) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let mut at = index;
    // Lùi qua `, tên` của danh sách.
    while at >= 2
        && tokens[at - 1] == Token::Comma
        && tokens.get(at - 2).and_then(identifier).is_some()
    {
        at -= 2;
    }
    at >= 3
        && name_at(at - 1) == Some("of")
        && matches!(name_at(at - 2), Some("update" | "share"))
        && (name_at(at - 3) == Some("for") || matches!(name_at(at - 3), Some("key" | "no")))
}

// Ngoặc đóng khớp ngoặc mở ở `open`.
fn close_of(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// One place a tenant table is used as a table (not as the qualifier of a column).
struct Reference {
    table: String,
    /// The name the statement filters it by: its alias, or the table's own name.
    binding: String,
    /// The target of `INSERT INTO`.
    into: bool,
    /// Index of the table's name among the tokens.
    at: usize,
    /// Inside the brackets of a `FROM` item that has an alias (`(a n JOIN b g ON …) x`): the alias hides the names
    /// inside, so only a filter between these two brackets counts for it.
    within: Option<(usize, usize)>,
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
    let indexes = text_tables::indexes().read().unwrap_or_else(PoisonError::into_inner);
    problem_in(sql, values, backend, tenant, registered, &indexes)
}

// `problem` với sổ chỉ mục "contains" cho sẵn (test truyền sổ riêng, không đụng sổ chung của tiến trình).
fn problem_in(
    sql: &str,
    values: &[Value],
    backend: DbBackend,
    tenant: Uuid,
    registered: &BTreeSet<String>,
    indexes: &std::collections::BTreeMap<String, String>,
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
                .any(|word| {
                    registered.contains(word) || text_tables::index_of(word, registered, indexes).is_some()
                }));
        let text = matches!(token, Token::Text(_));
        // `INSERT OR REPLACE` / `REPLACE INTO` / `UPDATE OR REPLACE` (SQLite): xoá dòng trùng khoá của bất kỳ khách
        // nào. `DO` (Postgres): khối lệnh chạy động.
        let replace = name_at(index) == Some("replace")
            && (name_at(index + 1) == Some("into")
                || (index.checked_sub(1).and_then(name_at) == Some("or")
                    && tokens.get(index + 1) != Some(&Token::Open)));
        let anonymous_block = index == 0 && name_at(index) == Some("do");
        // `MERGE INTO … USING … ON …` (Postgres): `ON` chọn nhánh `MATCHED` / `NOT MATCHED`, không lọc dòng nguồn — nhánh
        // `NOT MATCHED` chép dòng của khách khác. Chốt chặn không đọc lệnh này.
        let merge = name_at(index) == Some("merge") && name_at(index + 1) == Some("into");
        // Postgres: hàm đổ cả bảng / schema / database ra XML, và thống kê cột (`pg_stats` giữ giá trị hay gặp của mọi
        // khách): đọc dòng của mọi khách mà câu không ghi tên bảng nào — từ chối trên handle của khách.
        // Cả khi ghi kèm schema (`pg_catalog.pg_stats`: từ sau dấu chấm là `Quoted`) hay trong ngoặc kép.
        // SQLite: bảng thống kê / trang thô (`sqlite_stat4`, `main.sqlite_stat4`, `[sqlite_stat4]`).
        let dump = identifier(token).is_some_and(|word| match backend {
            DbBackend::Postgres => {
                keywords::DUMPS.contains(&word)
                    || keywords::DUMP_PREFIXES.iter().any(|prefix| word.starts_with(prefix))
            }
            _ => keywords::SQLITE_DUMPS.contains(&word),
        });
        // Postgres nối hai chuỗi liền nhau cách bởi xuống dòng (`'… notes_' \n 'note'`): tên bảng ghép từ hai chuỗi
        // không thấy được ở từng chuỗi — từ chối.
        let joined_text = backend == DbBackend::Postgres
            && text
            && index.checked_sub(1).is_some_and(|before| matches!(tokens[before], Token::Text(_)));
        if *token == Token::Unsafe
            || (text && table_position)
            || named
            || replace
            || anonymous_block
            || merge
            || dump
            || joined_text
        {
            return Some(UNREADABLE.to_owned());
        }
    }
    let mut references = Vec::new();
    // Vị trí các tên gắn trùng chính tên bảng của chúng: bỏ qua khi tìm lần dùng bảng.
    let mut self_aliases = BTreeSet::new();
    // Chỗ của từng token (khối, mệnh đề, ngoặc): chỉ tính khi câu chạm bảng khách.
    let mut scope: Option<Scopes> = None;
    for (index, token) in tokens.iter().enumerate() {
        // `x.bảng` đã thành tên ở `keywords::classify`: `schema.bảng` (hay cột trùng tên bảng khách) — từ chối.
        // `schema.bảng.cột`: tiền tố của cột, không phải một lần dùng bảng.
        if let Token::Quoted(name) = token
            && registered.contains(name.as_str())
            && index.checked_sub(1).is_some_and(|before| tokens.get(before) == Some(&Token::Dot))
            && tokens.get(index + 1) != Some(&Token::Dot)
        {
            return Some(name.clone());
        }
        let Token::Name(name) = token else { continue };
        if self_aliases.contains(&index) {
            continue;
        }
        // `FOR UPDATE | SHARE OF a, b` (khoá dòng): tên bảng ở đó trỏ tới một lần dùng bảng đã có, không đọc bảng lần nữa.
        if lock_target(&tokens, index) {
            continue;
        }
        // `"t"."cột"`: tên bảng làm tiền tố của cột, không phải một lần dùng bảng.
        if !registered.contains(name.as_str()) || tokens.get(index + 1) == Some(&Token::Dot) {
            continue;
        }
        // `schema.bảng`: tên bảng của khách có schema đứng trước — không đọc được là bảng đích hay bảng đọc, từ chối.
        if index.checked_sub(1).is_some_and(|before| tokens.get(before) == Some(&Token::Dot)) {
            return Some(name.clone());
        }
        // CTE mang tên bảng khách (`WITH bảng AS (…)`, `WITH bảng(a, b) AS (…)`): tên sau đó trỏ tới CTE hay bảng tuỳ
        // chỗ — không đọc chắc.
        let defines_cte =
            matches!(index.checked_sub(1).map(|before| &tokens[before]), Some(Token::Comma))
                || matches!(index.checked_sub(1).and_then(name_at), Some("with" | "recursive"));
        let as_at = if tokens.get(index + 1) == Some(&Token::Open) {
            close_of(&tokens, index + 1).map(|close| close + 1)
        } else {
            Some(index + 1)
        };
        if defines_cte
            && as_at.is_some_and(|at| {
                name_at(at) == Some("as")
                    && (tokens.get(at + 1) == Some(&Token::Open)
                        || matches!(name_at(at + 1), Some("materialized" | "not")))
            })
        {
            return Some(UNREADABLE.to_owned());
        }
        // `x IN bảng` (SQLite): bảng đọc trong một biểu thức, không phải mục `FROM` — vế lọc của khối không lọc nó.
        if index.checked_sub(1).and_then(name_at) == Some("in") {
            return Some(name.clone());
        }
        let scope = scope.get_or_insert_with(|| scopes(&tokens));
        let mut next = index + 1;
        // Postgres `ONLY (bảng) tên`: tên gắn sau ngoặc là của chính bảng.
        let only = backend == DbBackend::Postgres
            && index.checked_sub(2).and_then(name_at) == Some("only")
            && tokens.get(index - 1) == Some(&Token::Open)
            && tokens.get(index + 1) == Some(&Token::Close);
        if only {
            next += 1;
        }
        // Ngoặc quanh bảng (ra tới subquery chứa nó): chỉ nhận ngoặc của `ONLY (…)` và ngoặc của một mục `FROM`
        // (`FROM (a JOIN b ON …)`). Mục trong ngoặc có tên gắn sau ngoặc (`(a n JOIN b g ON …) x`) che tên bên trong:
        // bên ngoài, `n` có thể là bảng khác (`(a n) x, (…) n`), nên chỉ vế lọc nằm trong ngoặc (gần nhất có tên gắn)
        // được tính. Ngoặc khác (`count(bảng)`): không đọc chắc, từ chối.
        let mut within = None;
        let mut around = scope.parent[index];
        while let Some(open) = around {
            if opens_block(&tokens, open) {
                break;
            }
            if !(only && open + 1 == index) {
                if !from_item_paren(&tokens, open) {
                    return Some(name.clone());
                }
                let Some(&close) = scope.close_of.get(&open) else { return Some(name.clone()) };
                if !readable_after(&tokens, close + 1, false) {
                    // Tên gắn: `[AS] tên [(cột, …)]`, rồi thứ đọc chắc.
                    let mut after = close + 1;
                    if name_at(after) == Some("as") {
                        after += 1;
                    }
                    if alias_at(&tokens, after).is_none() {
                        return Some(name.clone());
                    }
                    after += 1;
                    if tokens.get(after) == Some(&Token::Open) {
                        let Some(columns) = close_of(&tokens, after) else {
                            return Some(name.clone());
                        };
                        after = columns + 1;
                    }
                    if !readable_after(&tokens, after, false) {
                        return Some(name.clone());
                    }
                    within = within.or(Some((open, close)));
                }
            }
            around = scope.parent[open];
        }
        let into = index.checked_sub(1).and_then(name_at) == Some("into");
        if name_at(next) == Some("as") {
            next += 1;
        }
        let binding = match alias_at(&tokens, next) {
            Some(alias) if !registered.contains(alias) => {
                next += 1;
                alias.to_owned()
            }
            // Tên gắn trùng chính tên bảng (`FROM notes_note notes_note`): vẫn là bảng đó; token tên gắn không phải
            // một lần dùng bảng nữa.
            Some(alias) if alias == name => {
                self_aliases.insert(next);
                next += 1;
                name.clone()
            }
            _ => name.clone(),
        };
        // `FROM t values (a, b, …)` (Postgres nhận `values` làm tên gắn kèm danh sách đổi tên cột): tên gắn và cột
        // `tenant_id` đều đổi, không đọc chắc — từ chối. `INSERT INTO t VALUES …` là từ khoá thật.
        if !into && name_at(next) == Some("values") {
            return Some(name.clone());
        }
        // Mệnh đề chọn mẫu / chọn index sau bảng không đổi bảng nào bị đọc: Postgres `TABLESAMPLE m (…) [REPEATABLE
        // (…)]`, SQLite `INDEXED BY i` / `NOT INDEXED`.
        if backend == DbBackend::Postgres && name_at(next) == Some("tablesample") {
            let sample = (alias_at(&tokens, next + 1).is_some()
                && tokens.get(next + 2) == Some(&Token::Open))
            .then(|| close_of(&tokens, next + 2))
            .flatten();
            let Some(close) = sample else { return Some(name.clone()) };
            next = close + 1;
            if name_at(next) == Some("repeatable") && tokens.get(next + 1) == Some(&Token::Open) {
                let Some(close) = close_of(&tokens, next + 1) else { return Some(name.clone()) };
                next = close + 1;
            }
        }
        if backend == DbBackend::Sqlite {
            if name_at(next) == Some("indexed")
                && name_at(next + 1) == Some("by")
                && tokens.get(next + 2).and_then(identifier).is_some()
            {
                next += 3;
            } else if name_at(next) == Some("not") && name_at(next + 1) == Some("indexed") {
                next += 2;
            }
        }
        if !readable_after(&tokens, next, into) {
            return Some(name.clone());
        }
        references.push(Reference { table: name.clone(), binding, into, at: index, within });
    }
    // Chỉ mục "contains" của bảng khách (SQLite FTS5, chung mọi khách, không có `tenant_id`): chỉ nhận dạng kernel dựng.
    if tokens.iter().any(|token| {
        identifier(token)
            .is_some_and(|name| text_tables::index_of(name, registered, indexes).is_some())
    }) {
        let scope = scope.get_or_insert_with(|| scopes(&tokens));
        if let Some(index) = text_tables::problem(&tokens, scope, &references, registered, indexes)
        {
            return Some(index);
        }
    }
    if references.is_empty() {
        return None;
    }
    // Từ khoá không ngoặc mà chốt chặn không phân định được là từ khoá hay tên (`keywords::classify`).
    if tokens.contains(&Token::Ambiguous) {
        return Some(UNREADABLE.to_owned());
    }
    let scope = scope.unwrap_or_else(|| scopes(&tokens));
    let is_tenant = |index: usize| matches!(values.get(index), Some(Value::Uuid(Some(value))) if *value == tenant);
    // Mỗi vế `tenant_id = <tham số của khách>` (hay đảo hai vế), với tên gắn ở trước dấu chấm nếu có.
    // Mỗi vế lọc gắn với khối truy vấn của nó (câu chính, hay một subquery / CTE trong ngoặc): chỉ tính cho lần dùng
    // bảng trong cùng khối — tên gắn trùng ở khối khác, hay vế lọc bảng ngoài viết trong subquery, không tính.
    // (tên gắn, khối, vị trí của `=`, vị trí tên bảng duy nhất nó lọc được — `ON` của phép nối ngoài) / (khối, vị trí
    // của `=`).
    let mut qualified: Vec<(String, usize, usize, Option<usize>)> = Vec::new();
    let mut unqualified: Vec<(usize, usize)> = Vec::new();
    // Bảng mà vế lọc ở `place` thấy được (vế trong `ON` / ngoặc mục `FROM`: chỉ bảng của chính phép nối đó).
    let sees = |place: usize, at: usize| match on_reach(&tokens, place) {
        None => true,
        Some((start, on)) => start.is_none_or(|start| start < at) && at < on,
    };
    // Phép nối không đọc chắc được (nối lồng không ngoặc, RIGHT JOIN mà vế trái không phải một bảng): từ chối.
    if scope.right_or_full {
        return Some(UNREADABLE.to_owned());
    }
    let column_at = |index: usize| name_at(index) == Some("tenant_id");
    let operands = Operands { tokens: &tokens, backend, is_tenant };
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
    // Hai `DO UPDATE` trong một khối (SQLite nhận nhiều `ON CONFLICT` cho một `INSERT`): mỗi nhánh cập nhật cần vế lọc
    // riêng mà chốt chặn chỉ đọc một — từ chối.
    if updates
        .iter()
        .enumerate()
        .any(|(n, at)| updates[n + 1..].iter().any(|other| scope.block[*other] == scope.block[*at]))
    {
        return Some(UNREADABLE.to_owned());
    }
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
    if let Some(table) = set_problem(&tokens, &references, &assignments, &operands, upsert) {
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
        // Vế lọc: cột khách (có thể ghi tên gắn, `COLLATE` an toàn) so với giá trị của khách (tham số, `($1)`, Postgres
        // `CAST($1 AS uuid)`), hay đảo hai vế; vế phải là `excluded.tenant_id` (upsert) thì vế kết thúc ở token thứ ba
        // sau `=`. `first` / `last`: token đầu / cuối của cả vế.
        let reversed = (index >= 3 && excluded_at(index - 3))
            .then(|| operands.column_from(index + 1))
            .flatten();
        let found = if let Some((column, last)) = reversed {
            // `excluded.tenant_id = t.tenant_id` (đảo hai vế).
            Some((column, index - 3, last, true))
        } else if let Some((column, first)) = operands.column_to(index - 1) {
            if let Some(last) = operands.tenant_value_from(index + 1) {
                Some((column, first, last, false))
            } else if excluded_at(index + 1) {
                Some((column, first, index + 3, true))
            } else {
                None
            }
        } else if let Some(first) = operands.tenant_value_to(index - 1)
            && let Some((column, last)) = operands.column_from(index + 1)
        {
            Some((column, first, last, false))
        } else {
            None
        };
        let Some((column, first, last, excluded)) = found else { continue };
        let qualifier = column
            .checked_sub(2)
            .filter(|_| tokens.get(column - 1) == Some(&Token::Dot))
            .and_then(|at| tokens.get(at))
            .and_then(identifier);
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
        // Vế phải đứng một mình giữa `WHERE` / `ON` / `AND` / `(` và `AND` / `)` / mệnh đề kế / hết câu: không là
        // một phần của biểu thức lớn hơn (`(tenant_id = ?) IS NOT TRUE`, `tenant_id = ? = 0`, `NOT tenant_id = ?`,
        // `x BETWEEN a AND tenant_id = ?`).
        let before_ok = scope.starts_filter(&tokens, first.checked_sub(1));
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
        match (qualifier, scope.outer_on[index]) {
            // Trong `ON` của LEFT JOIN: chỉ lọc đúng lần dùng bảng được nối vào (theo vị trí: SQLite cho hai mục `FROM`
            // trùng tên gắn), không lọc bảng bên kia; không xác định được bảng nối thì không lọc bảng nào.
            (Some(qualifier), Some(Some(joined))) => {
                qualified.push((qualifier.to_owned(), block, index, Some(joined)));
            }
            (Some(qualifier), None) => qualified.push((qualifier.to_owned(), block, index, None)),
            (_, Some(_)) => {}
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
        let inside = |place: usize| {
            reference.within.is_none_or(|(open, close)| open < place && place < close)
        };
        if let Some(found) = qualified.iter().position(|(qualifier, at, place, only)| {
            *qualifier == reference.binding
                && only.is_none_or(|only| only == reference.at)
                && *at == block
                && side(*place)
                && inside(*place)
                && sees(*place, reference.at)
        }) {
            qualified.swap_remove(found);
        } else if let Some(found) = unqualified.iter().position(|(at, place)| {
            *at == block && side(*place) && inside(*place) && sees(*place, reference.at)
        }) {
            unqualified.swap_remove(found);
        } else {
            return Some(reference.table.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_attacks;
#[cfg(test)]
mod tests_attacks_more;
#[cfg(test)]
mod tests_registry;
#[cfg(test)]
mod tests_syntax;
