//! Bảng `menus_menus` (menu theo `key`, `locale`) và `menus_items` (mục menu, cây nhiều tầng).
//! Chưa có `tenant_id` / `org_id`: bước 33 và 34 thêm cho mọi bảng cùng lúc.
//!
//! Đích của mục chỉ giữ loại và ID trong sổ đối tượng (`ref_kind`, `ref_id`) — không foreign key
//! xuyên module.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_menus"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("menus_menus")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("locale", 35))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một menu cho mỗi (`key`, `locale`): database chặn cả khi hai request tạo cùng lúc. Index
        // này cũng phục vụ đọc menu công khai.
        plan.create_index(
            Index::unique("menus_menus_key_locale_unique").on("menus_menus", ["key", "locale"]),
        );
        plan.create_table(
            Table::new("menus_items")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("menu_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::integer("position"))
                // Rỗng: lấy tiêu đề của đối tượng đích.
                .column(schema::string_len("label", 200))
                .column(schema::string_len_null("url", 2048))
                .column(schema::string_len_null("ref_kind", 64))
                .column(schema::string_len_null("ref_id", 64))
                .column(schema::boolean("auto_children"))
                .column(schema::integer_null("auto_children_limit"))
                .column(schema::string_len_null("icon", 32))
                .column(schema::string_len_null("highlight", 16))
                .column(schema::string_len_null("badge_text", 32))
                .column(schema::string_len_null("badge_tone", 16))
                .column(schema::timestamp_with_time_zone_null("badge_from"))
                .column(schema::timestamp_with_time_zone_null("badge_until"))
                .column(schema::string_len_null("feature_kind", 64))
                .column(schema::string_len_null("feature_id", 64)),
        );
        // Mục của một menu theo thứ tự.
        plan.create_index(
            Index::new("menus_items_menu_position_idx").on("menus_items", ["menu_id", "position"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("menus_items");
        plan.drop_table("menus_menus");
    }
}
