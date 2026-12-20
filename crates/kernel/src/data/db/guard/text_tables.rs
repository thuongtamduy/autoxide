//! The "contains" index of a tenant table for the runtime tenant guard (SQLite FTS5 table `<table>_<column>_text` and
//! its shadow tables, see `search::text_index_name`). The index holds every tenant's rows and has no `tenant_id`: read
//! alone, it tells which rows of other tenants contain a text. Split from `guard.rs` by responsibility.
//!
//! Accepted only in the exact form the kernel's search builds: `FROM (SELECT rowid [AS rowid] FROM x_text WHERE x_text
//! MATCH ?) [AS] m CROSS JOIN <table> [[AS] b] WHERE …`, those two `FROM` items only, with `b.rowid = m.rowid`
//! standing alone in the `WHERE`: only rows of that (filtered) table come out. Shadow tables are always refused.

use std::collections::BTreeSet;

use super::scopes::{Scopes, ends_filter};
use super::{Reference, Token, alias_at, identifier};

// Hậu tố của bảng phụ FTS5 (danh sách cố định của SQLite, như `search::text_index`).
const SHADOW: [&str; 5] = ["data", "idx", "content", "docsize", "config"];

/// The tenant table whose "contains" index `name` is (`<table>_<column>_text`), and whether `name` is one of the
/// index's shadow tables. `None`: not such an index (or `name` is itself a tenant table).
pub(super) fn index_of<'r>(
    name: &str,
    registered: &'r BTreeSet<String>,
) -> Option<(&'r str, bool)> {
    if registered.contains(name) {
        return None;
    }
    let (index, shadow) = match name.rsplit_once("_text_") {
        Some((head, suffix)) if SHADOW.contains(&suffix) => (head, true),
        _ => (name.strip_suffix("_text")?, false),
    };
    registered
        .iter()
        .find(|table| {
            index
                .strip_prefix(table.as_str())
                .and_then(|rest| rest.strip_prefix('_'))
                .is_some_and(|column| !column.is_empty())
        })
        .map(|table| (table.as_str(), shadow))
}

/// The first "contains" index of a tenant table that `tokens` reads outside the accepted form; `None` when every
/// such read fits.
pub(super) fn problem(
    tokens: &[Token],
    scope: &Scopes,
    references: &[Reference],
    registered: &BTreeSet<String>,
) -> Option<String> {
    for (at, token) in tokens.iter().enumerate() {
        // Cả tên sau dấu chấm (`main.x_text`: `Quoted`).
        let Some(name) = identifier(token) else { continue };
        // Tên sau / trước dấu chấm là tiền tố hay cột, không phải lần đọc bảng — nhưng `schema.bảng` thì từ chối.
        if tokens.get(at + 1) == Some(&Token::Dot) {
            continue;
        }
        let Some((table, shadow)) = index_of(name, registered) else { continue };
        if shadow || at.checked_sub(1).is_some_and(|before| tokens[before] == Token::Dot) {
            return Some(name.to_owned());
        }
        if !joined_by_rowid(tokens, scope, references, at, table) {
            return Some(name.to_owned());
        }
    }
    None
}

// Chỉ mục ở `at` đúng dạng kernel dựng, không hơn: `FROM (SELECT rowid [AS rowid] FROM x WHERE x MATCH ?) [AS] m CROSS
// JOIN <bảng khách> [[AS] b] WHERE …`, trong đó khối ngoài chỉ có hai mục `FROM` đó (không phép nối ngoài, không tên
// gắn trùng), `m` khác tên gắn của bảng khách, và có vế lọc đứng một mình `b.rowid = m.rowid` (hay đảo hai vế). Bảng
// dẫn xuất chỉ trả `rowid` khớp, nên khối ngoài chỉ ra dòng của bảng khách đã lọc.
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
