//! Dịch bằng AI: bảng yêu cầu dịch, và cột `translated_from_revision_id` của mục — bản
//! dịch được dịch từ revision nào của bản gốc (để báo bản dịch đã cũ).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan, Table};

pub(crate) struct Migration;

const TABLE: &str = "content_translation_requests";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_translation_requests"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_entries")
                .add_column(schema::uuid_null("translated_from_revision_id")),
        );
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("source_entry_id"))
                .column(schema::uuid("source_revision_id"))
                .column(schema::string_len("target_locale", 35))
                .column(schema::uuid_null("target_entry_id"))
                .column(schema::timestamp_with_time_zone_null("target_updated_at"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("active_key", 80))
                .column(schema::string_len_null("error_code", 80))
                .column(schema::uuid_null("result_entry_id"))
                .column(schema::uuid_null("created_by"))
                .column(schema::uuid_null("created_by_api_key_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("content_translation_requests_active_unique").on(TABLE, ["active_key"]),
        );
        plan.create_index(
            Index::new("content_translation_requests_source_idx")
                .on(TABLE, ["source_entry_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
        plan.alter_table(
            Alter::table("content_entries").drop_column("translated_from_revision_id"),
        );
    }
}
