//! The "contains" index of a tenant table for the runtime tenant guard (SQLite FTS5 table `<table>_<column>_text` and
//! its shadow tables, see `search::text_index_name`). The index holds every tenant's rows and has no `tenant_id`: read
//! alone, it tells which rows of other tenants contain a text. Split from `guard.rs` by responsibility.
//!
//! Which table an index belongs to is read from the live schema (the trigger `<index>_insert` the kernel creates on
//! that table), never guessed from the name (`notes_note_title_text` could be `notes` + `note_title`).
//!
//! Accepted only in the exact form the kernel's search builds: a plain `SELECT` whose `FROM` is `(SELECT rowid [AS
//! rowid] FROM x_text WHERE x_text MATCH ?) [AS] m CROSS JOIN <table> [[AS] b]`, those two items only, with
//! `b.rowid = m.rowid` standing alone in its `WHERE`, and `m` named nowhere else (nor a bare `rowid`, which reads
//! `m`'s column) in that `SELECT`: only rows of that (filtered) table come out, and no condition reads `m` over other tenants'
//! matches. (A condition on the tenant table may still be evaluated on other tenants' rows before the tenant filter,
//! as in any statement: the guard stops mistakes, not SQL written to probe.) `MATCH` takes a parameter or a string,
//! which is scanned for table names like any string. Shadow tables are always refused, and so is an FTS5 table
//! whose table cannot be read from the schema (no `<index>_insert` trigger).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{OnceLock, PoisonError, RwLock};

use super::scopes::{Scopes, ends_filter};
use super::{Reference, Token, UNREADABLE, alias_at, identifier};

// Hậu tố của bảng phụ FTS5 (danh sách cố định của SQLite, như `search::text_index`).
const SHADOW: [&str; 5] = ["data", "idx", "content", "docsize", "config"];

// Sổ chỉ mục "contains" của tiến trình: tên chỉ mục → bảng gốc (chữ thường), đọc từ schema thật sau migration; chỉ thêm.
// Bảng gốc rỗng: bảng FTS5 không đọc được bảng gốc (thiếu trigger) — từ chối trên handle khách.
static INDEXES: OnceLock<RwLock<BTreeMap<String, String>>> = OnceLock::new();

pub(super) fn indexes() -> &'static RwLock<BTreeMap<String, String>> {
    INDEXES.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Records "contains" indexes (`index → table`) read from the live SQLite schema.
pub(super) fn register(found: impl IntoIterator<Item = (String, String)>) {
    let mut map = indexes().write().unwrap_or_else(PoisonError::into_inner);
    map.extend(found);
}

/// The live schema's query for the indexes: an FTS5 table with the kernel's trigger `<index>_insert` on its table.
/// Every FTS5 table counts, with an empty table when the trigger is missing.
pub(super) const SQLITE_INDEXES: &str = "SELECT v.name AS name, coalesce(t.tbl_name, '') AS base \
     FROM sqlite_master v LEFT JOIN sqlite_master t ON t.type = 'trigger' AND t.name = v.name || '_insert' \
     WHERE v.type = 'table' AND lower(v.sql) LIKE 'create virtual table%using fts5%'";

/// The tenant table whose "contains" index `name` is, and whether `name` is one of the index's shadow tables.
/// `None`: not the index of a tenant table.
pub(super) fn index_of<'i>(
    name: &str,
    registered: &BTreeSet<String>,
    indexes: &'i BTreeMap<String, String>,
) -> Option<(&'i str, bool)> {
    if registered.contains(name) {
        return None;
    }
    let (index, shadow) = match indexes.get_key_value(name) {
        Some((index, _)) => (index.as_str(), false),
        None => {
            let (head, suffix) = name.rsplit_once('_')?;
            (SHADOW.contains(&suffix) && indexes.contains_key(head)).then_some((head, true))?
        }
    };
    let table = indexes.get(index)?;
    // Không biết bảng gốc: coi như bảng phụ — luôn từ chối.
    if table.is_empty() {
        return Some((table.as_str(), true));
    }
    registered.contains(table).then_some((table.as_str(), shadow))
}

/// The first "contains" index of a tenant table that `tokens` reads outside the accepted form; `None` when every
/// such read fits.
pub(super) fn problem(
    tokens: &[Token],
    scope: &Scopes,
    references: &[Reference],
    registered: &BTreeSet<String>,
    indexes: &BTreeMap<String, String>,
) -> Option<String> {
    for (at, token) in tokens.iter().enumerate() {
        // Cả tên sau dấu chấm (`main.x_text`: `Quoted`).
        let Some(name) = identifier(token) else { continue };
        // Tên trước dấu chấm là tiền tố của cột, không phải lần đọc bảng.
        if tokens.get(at + 1) == Some(&Token::Dot) {
            continue;
        }
        let Some((table, shadow)) = index_of(name, registered, indexes) else { continue };
        if shadow
            || at.checked_sub(1).is_some_and(|before| tokens[before] == Token::Dot)
            || !joined_by_rowid(tokens, scope, references, at, table)
        {
            return Some(UNREADABLE.to_owned());
        }
    }
    None
}

// Chỉ mục ở `at` đúng dạng kernel dựng, không hơn: `SELECT … FROM (SELECT rowid [AS rowid] FROM x WHERE x MATCH ?)
// [AS] m CROSS JOIN <bảng khách> [[AS] b] WHERE …`, trong đó khối ngoài là `SELECT` thuần chỉ có hai mục `FROM` đó
// (không phép nối ngoài, không tên gắn trùng), `m` khác tên gắn của bảng khách và chỉ xuất hiện ở vế lọc đứng một mình
// `b.rowid = m.rowid` (hay đảo hai vế). Bảng dẫn xuất chỉ trả `rowid` khớp, nên khối ngoài chỉ ra dòng của bảng khách
// đã lọc, và không điều kiện nào chạy trên dòng khớp của khách khác.
fn joined_by_rowid(
    tokens: &[Token],
    scope: &Scopes,
    references: &[Reference],
    at: usize,
    table: &str,
) -> bool {
    let name = |at: usize| match tokens.get(at) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let Some(open) = scope.parent[at] else { return false };
    let Some(&close) = scope.close_of.get(&open) else { return false };
    if !super::opens_block(tokens, open) || open.checked_sub(1).and_then(name) != Some("from") {
        return false;
    }
    // Thân bảng dẫn xuất: `SELECT rowid [AS rowid] FROM x WHERE x MATCH <tham số | chuỗi>`.
    let index = tokens.get(at).and_then(identifier);
    let is_index = |at: usize| tokens.get(at).and_then(identifier) == index;
    let mut body = open + 1;
    let mut take = |word: &str| {
        let fits = name(body) == Some(word);
        body += 1;
        fits
    };
    if !(take("select") && take("rowid")) {
        return false;
    }
    if name(body) == Some("as") {
        if tokens.get(body + 1).and_then(identifier) != Some("rowid") {
            return false;
        }
        body += 2;
    }
    if !(name(body) == Some("from")
        && is_index(body + 1)
        && name(body + 2) == Some("where")
        && is_index(body + 3)
        && name(body + 4) == Some("match")
        && matches!(tokens.get(body + 5), Some(Token::Placeholder(_) | Token::Text(_)))
        && body + 6 == close)
    {
        return false;
    }
    // Sau ngoặc: `[AS] m CROSS JOIN <bảng khách> [[AS] b] WHERE`.
    let mut after = close + 1;
    if name(after) == Some("as") {
        after += 1;
    }
    let Some(alias) = alias_at(tokens, after) else { return false };
    if !(name(after + 1) == Some("cross") && name(after + 2) == Some("join")) {
        return false;
    }
    let joined = after + 3;
    let Some(reference) = references
        .iter()
        .find(|reference| reference.at == joined && reference.table == table && !reference.into)
    else {
        return false;
    };
    let mut next = joined + 1;
    if name(next) == Some("as") {
        next += 1;
    }
    if reference.binding != reference.table
        || tokens.get(next).and_then(identifier) == Some(&reference.binding)
    {
        next += 1;
    }
    if name(next) != Some("where") || reference.binding == alias {
        return false;
    }
    let outer = scope.block[open];
    // Khối ngoài là một `SELECT` thuần (không `UPDATE … FROM` thêm bảng đích trùng tên gắn, không `INSERT … SELECT`,
    // không vế UNION): khối 0 bắt đầu ở token 0, khối của subquery bắt đầu ngay sau ngoặc mở.
    if outer >= tokens.len() || name(outer) != Some("select") {
        return false;
    }
    // `m` chỉ xuất hiện ở vế nối; không `rowid` trần ngoài thân bảng dẫn xuất (trong khối ngoài nó là cột của `m`): điều
    // kiện khác trên `m` chạy trên dòng khớp của mọi khách trước khi phép nối lọc. Chỉ xét trong cặp ngoặc chứa khối ngoài (cả câu, khi
    // không có): tên `m` không thấy được ở ngoài đó, nên một câu đọc chỉ mục nhiều lần (câu con tìm chữ, lặp ở từng nhánh)
    // vẫn đọc được, mỗi lần một cặp ngoặc.
    let end = outer
        .checked_sub(1)
        .and_then(|before| scope.close_of.get(&before))
        .map_or(tokens.len(), |close| *close);
    let within = || tokens.iter().enumerate().take(end).skip(outer);
    let mentions = within()
        .filter(|(at, token)| {
            identifier(token) == Some(alias) && tokens.get(at + 1) == Some(&Token::Dot)
        })
        .count();
    let bare_rowid = within().any(|(at, token)| {
        !(open..=close).contains(&at)
            && identifier(token).is_some_and(|word| matches!(word, "rowid" | "oid" | "_rowid_"))
            && at.checked_sub(1).is_none_or(|before| tokens[before] != Token::Dot)
    });
    if mentions != 1 || bare_rowid {
        return false;
    }
    let binding = reference.binding.as_str();
    // `x . rowid` bắt đầu ở `start`: tên gắn `x`.
    let rowid_of = |start: usize| -> Option<&str> {
        let qualifier = tokens.get(start).and_then(identifier)?;
        (tokens.get(start + 1) == Some(&Token::Dot)
            && tokens.get(start + 2).and_then(identifier) == Some("rowid"))
        .then_some(qualifier)
    };
    tokens.iter().enumerate().any(|(equals, token)| {
        if *token != Token::Equals || equals < 3 || scope.block[equals] != outer {
            return false;
        }
        let (Some(left), Some(right)) = (rowid_of(equals - 3), rowid_of(equals + 1)) else {
            return false;
        };
        let pair = (left == alias && right == binding) || (right == alias && left == binding);
        pair && scope.filters[equals]
            && scope.starts_filter(tokens, (equals - 3).checked_sub(1))
            && ends_filter(tokens, equals + 4)
    })
}
