//! Text search in lists: "contains this string", case-insensitive and diacritic-insensitive ("da lat"
//! finds `Đà Lạt`), with the same results on SQLite and Postgres.
//!
//! The shared approach for every module:
//!
//! 1. Store a "search key" column holding text passed through [`fold`] (e.g. `search_key`), updated at the
//!    same time as the source column. This is done in Rust rather than with the database `LOWER()` /
//!    `unaccent()`: SQLite's `LOWER()` only knows ASCII, Postgres's follows the locale; `unaccent` exists
//!    only on Postgres, so the two databases would give two different results.
//! 2. Filter that column with `contains_verbatim(&fold(q))` (or `starts_with_verbatim`): `LIKE '%…%' ESCAPE '\'`,
//!    so a `%` or `_` typed by the user is an ordinary character, not a wildcard. The kernel offers no filter
//!    that lowercases in SQL.
//!
//! [`normalize`] (lowercase only) is the key for name uniqueness and sorting: `Anh` and `Ảnh` are two
//! different words so they must not count as duplicates.
//!
//! What [`normalize`], [`fold`] and [`word_key`] return for a text is stored by modules, so it is part of the stable
//! contract: it changes only in a major release, with what to recompute in the upgrade notes. (A newer Unicode version may
//! still change it for characters that had no meaning before.)
//!
//! "Contains" cannot use an index: the database scans the rows left after the other filters. That suffices
//! for a small table. A list that can grow large uses [`TextSearch`] instead: word search on a [`word_key`]
//! column with a "contains" index ([`create_text_index`]), as a ranked list with keyset pages
//! ([`TextSearch::page`]) or as a condition of any query ([`TextSearch::matches`]), the same on both databases.

pub(crate) mod text_index;
mod text_search;

pub use text_search::{TextQuery, TextSearch, create_text_index, drop_text_index, word_key};

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

/// Name of the "contains" index of `table.column` ([`create_text_index`]): the FTS5 table on SQLite, the GIN
/// index on Postgres.
pub(crate) fn text_index_name(table: &str, column: &str) -> String {
    format!("{table}_{column}_text")
}

// Tài liệu của hai hàm này ở `unstable::search`, nơi chúng công khai.
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) fn is_text_index_table(name: &str, table: &str, column: &str) -> bool {
    text_index::owns_table(&text_index_name(table, column), name)
}

#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) fn is_text_index(table: &str, index: &str, columns: &[String]) -> bool {
    matches!(columns, [column] if index == text_index_name(table, column))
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

/// Key for uniqueness and text sorting: trims surrounding whitespace, lowercases, and writes a letter with its marks one
/// way (Unicode NFC), so `Ảnh` typed on one system or another gives the same key, while `anh` differs.
pub fn normalize(text: &str) -> String {
    text.trim().to_lowercase().nfc().collect()
}

/// The form compared when searching: like [`normalize`], then strips diacritics: separates letters from
/// marks (Unicode NFD), drops the marks, `đ` → `d`. `Đường đến Đà Lạt` → `duong den da lat`. Marks go in every script
/// (Japanese `が` → `か`, the vowel signs of Hindi or Thai): a key for searching, which finds more there than what was
/// typed, never one for uniqueness ([`normalize`]) or for showing.
pub fn fold(text: &str) -> String {
    normalize(text)
        .nfd()
        .filter(|character| !is_combining_mark(*character))
        .map(|character| if character == 'đ' { 'd' } else { character })
        .collect()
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
        // "Ả" viết sẵn một ký tự hay "A" + dấu hỏi rời: cùng khoá.
        assert_eq!(normalize("A\u{0309}nh ĐẸP"), normalize("Ảnh đẹp"));
        assert_ne!(normalize("Ảnh"), normalize("anh"));
        assert_eq!(fold("東京"), "東京", "scripts without accents stay as they are");
    }
}
