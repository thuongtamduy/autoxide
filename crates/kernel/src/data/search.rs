//! Text search in lists: "contains this string", case-insensitive and diacritic-insensitive ("da lat"
//! finds `Đà Lạt`), with the same results on SQLite and Postgres.
//!
//! The shared approach for every module:
//!
//! 1. Store a "search key" column holding text passed through [`fold`] (e.g. `search_key`), updated at the
//!    same time as the source column. This is done in Rust rather than with the database `LOWER()` /
//!    `unaccent()`: SQLite's `LOWER()` only knows ASCII, Postgres's follows the locale; `unaccent` exists
//!    only on Postgres, so the two databases would give two different results.
//! 2. Filter with [`contains`] on that column: `LIKE '%…%' ESCAPE '\'`, so a `%` or `_` typed by the user is
//!    an ordinary character, not a wildcard.
//!
//! [`normalize`] (lowercase only) is the key for name uniqueness and sorting: `Anh` and `Ảnh` are two
//! different words so they must not count as duplicates. If [`fold`] changes, add a migration that
//! recomputes every stored search key column.
//!
//! "Contains" cannot use an index: the database scans the rows left after the other filters. That suffices
//! for a small table. A list that can grow large uses [`TextSearch`] instead: word search on a [`word_key`]
//! column with a "contains" index ([`create_text_index`]), ranked, with keyset pages, the same on both
//! databases. Search across several kinds of records, possibly in an external engine, is [`SearchIndex`]:
//! the module declares document kinds, and the engine is the default [`DatabaseSearch`] or an external one.

mod backend;
pub(crate) mod database;
mod index;
pub(crate) mod text_index;
mod text_search;

pub use backend::{
    SearchBackend, SearchDoc, SearchHit, SearchHits, SearchKind, SearchRequest, SearchSource,
};
pub(crate) use index::DATABASE_BACKEND;
pub use index::SearchIndex;
pub(crate) use index::{SEARCH_BACKEND, SEARCH_SYNC, SyncRunner, reindex_task};
pub use text_search::{TextQuery, TextSearch, create_text_index, drop_text_index, word_key};

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

/// Name of the "contains" index of `table.column` ([`create_text_index`]): the FTS5 table on SQLite, the GIN
/// index on Postgres.
pub fn text_index_name(table: &str, column: &str) -> String {
    format!("{table}_{column}_text")
}

/// Whether the table `name` belongs to the "contains" index of `table.column` ([`create_text_index`]; SQLite:
/// the FTS5 table [`text_index_name`] and its shadow tables, exact names; Postgres builds an index, no table).
/// Such a table is derived data, not tenant data: it has no `tenant_id` and no rows of its own, is kept in step
/// with the source table by triggers, and every search reads it only joined back to the source table by
/// `rowid`, under the caller's tenant condition. Schema checks skip it, provided `table` really has `column`.
pub fn is_text_index_table(name: &str, table: &str, column: &str) -> bool {
    text_index::owns_table(&text_index_name(table, column), name)
}

/// The FTS5 tables (SQLite) of every "contains" index, as a subquery for `name IN (...)`: a virtual table named
/// exactly [`text_index_name`] of a table and one of its columns that exist in the database. Backup, relocation
/// and rollback skip exactly these (rebuilt from the source table by triggers); a module's own virtual table
/// under any other name is still copied.
pub(crate) fn text_index_tables_sql() -> &'static str {
    // Chỉ đọc cột của bảng thường (`type = 'table'`): `pragma_table_info` trên bảng ảo mà module của nó chưa nạp thì lỗi.
    "SELECT t.name || '_' || p.name || '_text' FROM pragma_table_list t, pragma_table_info(t.name) p \
     WHERE t.schema = 'main' AND t.type = 'table'"
}

/// Whether `index` on `table`, over `columns`, is a "contains" index ([`create_text_index`]; Postgres: the GIN
/// trigram index [`text_index_name`] over exactly that one column of its source table). It indexes a text column,
/// not the tenant: every search through it keeps the caller's tenant condition on the same table. Schema checks
/// skip it for that reason.
pub fn is_text_index(table: &str, index: &str, columns: &[String]) -> bool {
    matches!(columns, [column] if index == text_index_name(table, column))
}

/// Key for uniqueness and text sorting: trims surrounding whitespace and lowercases.
pub fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

/// The form compared when searching: like [`normalize`], then strips diacritics: separates letters from
/// marks (Unicode NFD), drops the marks, `đ` → `d`. `Đường đến Đà Lạt` → `duong den da lat`.
pub fn fold(text: &str) -> String {
    normalize(text)
        .nfd()
        .filter(|character| !is_combining_mark(*character))
        .map(|character| if character == 'đ' { 'd' } else { character })
        .collect()
}

/// The form compared in "exact diacritic" matching: like [`normalize`], then merges letters and marks into
/// one form (Unicode NFC), so `Ảnh` typed on one machine or another gives the same string, while "anh" differs.
/// Used as the ranking tier before searching: in Vietnamese, `dấu / dầu / dâu` mean different things.
pub fn exact_key(text: &str) -> String {
    normalize(text).nfc().collect()
}

/// Escapes `\`, `%` and `_` for use in a `LIKE … ESCAPE '\'` pattern. Every `LIKE` pattern built from user
/// data goes through here.
pub(crate) fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thoat_ky_tu_dai_dien() {
        assert_eq!(escape_like(r"50%_a\b"), r"50\%\_a\\b");
        assert_eq!(normalize("  Ảnh ĐẸP "), "ảnh đẹp");
        assert_eq!(fold(" Đường đến Đà Lạt "), "duong den da lat");
        assert_eq!(fold("Ảnh ĐẸP, Crème brûlée"), "anh dep, creme brulee");
        assert_eq!(fold("東京"), "東京", "scripts without accents stay as they are");
        // "Ả" viết sẵn một ký tự hay "A" + dấu hỏi rời: cùng khoá.
        assert_eq!(exact_key(" A\u{0309}nh ĐẸP "), exact_key("ảnh đẹp"));
        assert_ne!(exact_key("ảnh"), exact_key("anh"));
    }
}
