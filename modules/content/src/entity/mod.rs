//! Entity (SeaORM) của các bảng `content_…`. Chỉ dùng trong module này.

pub(crate) mod ai_turn;
pub(crate) mod author;
pub(crate) mod banner;
pub(crate) mod campaign_draft;
pub(crate) mod content_type;
pub(crate) mod edit_lock;
pub(crate) mod embedding;
pub(crate) mod embedding_state;
pub(crate) mod entry;
pub(crate) mod entry_author;
pub(crate) mod entry_term;
pub(crate) mod menu;
pub(crate) mod menu_item;
pub(crate) mod not_found_path;
pub(crate) mod page_template;
pub(crate) mod placement;
pub(crate) mod published;
// Chỉ còn dữ liệu đo và test ghi bằng SeaORM; đường chạy dùng `publishing::words::IndexedWord`.
#[cfg(any(test, feature = "bench-seed"))]
pub(crate) mod published_word;
pub(crate) mod redirect;
pub(crate) mod revision;
pub(crate) mod schedule;
pub(crate) mod shared_section;
pub(crate) mod site_health;
pub(crate) mod site_region;
pub(crate) mod term;
pub(crate) mod term_translation;
pub(crate) mod theme;
pub(crate) mod theme_variant;
pub(crate) mod translation_request;
pub(crate) mod tree_lock;

use uuid::Uuid;

/// `UPDATE` đặt từng trường của `row` vào cột cùng tên (`update.set(Rec::COL, row.field.clone())` cho mỗi cặp):
/// thay cả dòng mà không viết lặp. `set_fields!(update, row, Rec { title => TITLE, … })`.
macro_rules! set_fields {
    ($update:expr, $row:expr, $record:ident { $($field:ident => $column:ident),* $(,)? }) => {{
        let update = $update;
        $(let update = update.set($record::$column, $row.$field.clone());)*
        update
    }};
}
pub(crate) use set_fields;

/// "Không có cha" trong cột `parent_key` (xem migration m0001).
pub(crate) const ROOT: Uuid = Uuid::nil();
