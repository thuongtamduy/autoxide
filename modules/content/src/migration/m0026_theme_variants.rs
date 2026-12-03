//! Bản chủ đề theo lịch (bước 67): ghi đè một phần theme gốc của một
//! website theo lịch (một lần, hằng ngày, hằng tuần), có ưu tiên, nháp / bật / tạm dừng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0026_theme_variants"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_theme_variants")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 120))
                // Phần ghi đè token (JSON trong `text`), cùng bộ kiểm với theme gốc.
                .column(schema::text("overrides"))
                .column(schema::string_len_null("effect", 16))
                .column(schema::string_len_null("effect_intensity", 8))
                .column(schema::text("schedule"))
                // Lịch `once`: khoảng UTC, để lọc nhanh; lịch lặp: NULL.
                .column(schema::timestamp_with_time_zone_null("starts_at"))
                .column(schema::timestamp_with_time_zone_null("ends_at"))
                .column(schema::integer("priority"))
                // `draft`, `active`, `paused`.
                .column(schema::string_len("status", 8))
                .column(schema::string_len_null("preset_key", 64))
                .column(schema::uuid_null("created_by"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::new("content_theme_variants_org_idx")
                .on("content_theme_variants", ["tenant_id", "org_id", "status"]),
        );
        plan.create_index(
            Index::new("content_theme_variants_list_idx")
                .on("content_theme_variants", ["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_theme_variants");
    }
}
