//! Nhãn (`media_tag`, `media_item_tag`) và ảnh thu nhỏ (`media_variant`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_create_tags_and_variants"
    }

    fn up(&self, plan: &mut Plan) {
        let backend = plan.backend();
        // `name_key` so sánh theo byte trên cả hai database, như ở m0001.
        let mut name_key = schema::text("name_key");
        if backend == autoxide_kernel::config::DatabaseBackend::Postgres {
            name_key = name_key.extra("COLLATE \"C\"");
        }
        plan.create_table(
            Table::new("media_tag")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 50))
                .column(name_key)
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Không có hai nhãn cùng tên (không phân biệt hoa thường); cũng để tìm và sắp theo tên.
        plan.create_index(Index::unique("media_tag_name_unique").on("media_tag", ["name_key"]));
        plan.create_table(
            Table::new("media_item_tag")
                .column(schema::uuid("item_id"))
                .column(schema::uuid("tag_id"))
                .primary_key(["item_id", "tag_id"]),
        );
        // Lọc item theo nhãn, đếm item của nhãn.
        plan.create_index(
            Index::new("media_item_tag_tag_idx").on("media_item_tag", ["tag_id", "item_id"]),
        );
        plan.create_table(
            Table::new("media_variant")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("item_id"))
                // Phiên bản nội dung gốc mà ảnh thu nhỏ này làm từ đó.
                .column(schema::uuid("version_id"))
                .column(schema::integer("width"))
                .column(schema::integer("height"))
                .column(schema::string_len("content_type", 255))
                .column(schema::big_integer("size"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("media_variant_unique")
                .on("media_variant", ["item_id", "version_id", "width"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["media_variant", "media_item_tag", "media_tag"] {
            plan.drop_table(table);
        }
    }
}
