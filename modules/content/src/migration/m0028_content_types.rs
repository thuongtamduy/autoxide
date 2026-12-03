//! Loại nội dung tự định nghĩa (bước 67): `content_types` (đội ngũ, dự
//! án, chi nhánh…) và cột `type_id` trên mục / bản công khai (mục của loại là `kind = custom`). Trường
//! riêng của loại là trường tự định nghĩa của kernel (đích `content.type.<key>`), không bảng riêng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["content_entries", "content_published"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0028_content_types"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_types")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("key", 64))
                // `{"one": {"en": …}, "many": {"en": …}}` (JSON trong `text`).
                .column(schema::text("labels"))
                .column(schema::string_len("icon", 32))
                .column(schema::boolean("routable"))
                .column(schema::string_len_null("path_prefix", 64))
                // `none`, `rich` hay `layout`.
                .column(schema::string_len("body", 8))
                .column(schema::boolean("has_seo"))
                .column(schema::boolean("listable"))
                .column(schema::boolean("active"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("content_types_key_unique").on("content_types", ["tenant_id", "key"]),
        );
        // Đường dẫn của loại không trùng trong một website (NULL — loại không có trang — không chặn nhau).
        plan.create_index(
            Index::unique("content_types_prefix_unique")
                .on("content_types", ["tenant_id", "org_id", "path_prefix"]),
        );
        plan.create_index(
            Index::new("content_types_list_idx").on("content_types", ["tenant_id", "id"]),
        );
        // Mỗi lệnh `ALTER TABLE` một cột: SQLite không nhận nhiều thay đổi trong một lệnh.
        for table in TABLES {
            plan.alter_table(Alter::table(table).add_column(schema::uuid_null("type_id")));
        }
        plan.create_index(
            Index::new("content_entries_type_idx")
                .on("content_entries", ["tenant_id", "type_id", "status", "id"]),
        );
        plan.create_index(
            Index::new("content_published_type_idx")
                .on("content_published", ["tenant_id", "type_id", "locale", "entry_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_published_type_idx", "content_published");
        plan.drop_index("content_entries_type_idx", "content_entries");
        for table in TABLES.iter().rev() {
            plan.alter_table(Alter::table(*table).drop_column("type_id"));
        }
        plan.drop_table("content_types");
    }
}
