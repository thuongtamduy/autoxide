//! Bảng `ai_usage`: token đã dùng mỗi ngày (UTC) theo từng việc, để giữ hạn mức
//! `AUTOXIDE_AI_DAILY_TOKEN_LIMIT` chung cho mọi tiến trình.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_usage"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("ai_usage")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("day", 10))
                .column(schema::string_len("purpose", 64))
                .column(schema::big_integer("input_tokens"))
                .column(schema::big_integer("output_tokens"))
                .column(schema::big_integer("requests"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một dòng mỗi (ngày, việc): thêm trùng bị chặn, tiến trình thua thì cộng vào dòng có sẵn.
        plan.create_index(
            Index::unique("ai_usage_day_purpose_unique").on("ai_usage", ["day", "purpose"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("ai_usage");
    }
}
