//! The "contains" index of a tenant table for the runtime tenant guard (SQLite FTS5 table `<table>_<column>_text` and
//! its shadow tables, see `search::text_index_name`). The index holds every tenant's rows and has no `tenant_id`: read
//! alone, it tells which rows of other tenants contain a text. Split from `guard.rs` by responsibility.
//!
//! Accepted only in the form the kernel's search builds: the index in a derived table of its own (`(SELECT rowid …
//! FROM x_text WHERE x_text MATCH ?) m`) joined in the enclosing block to the tenant table by `<table>.rowid =
//! m.rowid`, so only rows of that (filtered) table come out. Shadow tables are always refused.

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

// Chỉ mục ở `at` nằm trong một bảng dẫn xuất `(SELECT …) m` của khối ngoài, và khối ngoài có vế lọc đứng một mình
// `<tên gắn của bảng khách>.rowid = m.rowid` (hay đảo hai vế) với một lần dùng chính bảng khách đó trong khối ngoài.
fn joined_by_rowid(
    tokens: &[Token],
    scope: &Scopes,
    references: &[Reference],
    at: usize,
    table: &str,
) -> bool {
    let Some(open) = scope.parent[at] else { return false };
    // Ngoặc gần nhất phải là ngoặc mở khối của chính subquery (không trong ngoặc biểu thức nào khác).
    if !super::opens_block(tokens, open) || scope.block[at] != open + 1 {
        return false;
    }
    let Some(&close) = scope.close_of.get(&open) else { return false };
    let mut after = close + 1;
    if matches!(tokens.get(after), Some(Token::Name(word)) if word == "as") {
        after += 1;
    }
    let Some(alias) = alias_at(tokens, after) else { return false };
    let outer = scope.block[open];
    let bindings: Vec<&str> = references
        .iter()
        .filter(|reference| {
            reference.table == table && !reference.into && scope.block[reference.at] == outer
        })
        .map(|reference| reference.binding.as_str())
        .collect();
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
        let pair = (left == alias && bindings.contains(&right))
            || (right == alias && bindings.contains(&left));
        pair && scope.filters[equals]
            && scope.starts_filter(tokens, (equals - 3).checked_sub(1))
            && ends_filter(tokens, equals + 4)
    })
}
