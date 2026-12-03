//! Bỏ menu cũ của `content` (bước 17): menu của website là việc của module `menus`. Trước bản 1.0 không giữ đường
//! tương thích, nên bảng `content_menus` và `content_menu_items` bị xoá cùng endpoint của chúng.
//!
//! `down` dựng lại hai bảng đúng hình dạng sau `m0035_list_indexes` (cột `tenant_id`, index theo khách) để các
//! migration cũ hơn chạy `down` tiếp được; dữ liệu đã xoá thì không quay lại.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0037_drop_old_menus"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bước thu hẹp cố ý — menu cũ đã thay bằng module `menus`, trước 1.0 không giữ tương thích.
        plan.drop_table("content_menu_items");
        // migration-safety: như trên.
        plan.drop_table("content_menus");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_menus")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("locale", 35))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "content_menus", "content_menus_unique", &["tenant_id", "key", "locale"], true);
        index(plan, "content_menus", "content_menus_page_idx", &["tenant_id", "key", "id"], false);
        plan.create_table(
            Table::new("content_menu_items")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("menu_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::integer("sort_order"))
                .column(schema::string_len("label", 200))
                .column(schema::uuid_null("target_entry_id"))
                .column(schema::uuid_null("target_term_id"))
                .column(schema::text_null("target_url")),
        );
        index(
            plan,
            "content_menu_items",
            "content_menu_items_menu_idx",
            &["tenant_id", "menu_id", "sort_order"],
            false,
        );
    }
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}
