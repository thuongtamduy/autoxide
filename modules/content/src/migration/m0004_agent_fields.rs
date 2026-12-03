//! Cột cho AI agent (bước 18): mục do API key nào tạo (quyền `content.write_own`,
//! `content.publish_own`), xin duyệt, đánh dấu nội dung do AI tạo và việc một người đã duyệt.
//!
//! Mỗi lệnh `ALTER TABLE` một cột: SQLite không nhận nhiều thay đổi trong một lệnh. Cột bool có
//! mặc định `false` để dòng có sẵn hợp lệ; cột còn lại cho phép `NULL`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const ENTRY_COLUMNS: [&str; 4] =
    ["created_by_api_key_id", "ai_generated", "review_requested_at", "review_requested_by"];
const PUBLISHED_COLUMNS: [&str; 3] = ["ai_generated", "ai_reviewed_by", "ai_reviewed_at"];

fn add(plan: &mut Plan, table: &'static str, column: schema::Column) {
    plan.alter_table(Alter::table(table).add_column(column));
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_agent_fields"
    }

    fn up(&self, plan: &mut Plan) {
        let entries = "content_entries";
        add(plan, entries, schema::uuid_null("created_by_api_key_id"));
        add(plan, entries, schema::boolean("ai_generated").default(false).to_owned());
        add(plan, entries, schema::timestamp_with_time_zone_null("review_requested_at"));
        add(plan, entries, schema::uuid_null("review_requested_by"));
        let published = "content_published";
        add(plan, published, schema::boolean("ai_generated").default(false).to_owned());
        add(plan, published, schema::uuid_null("ai_reviewed_by"));
        add(plan, published, schema::timestamp_with_time_zone_null("ai_reviewed_at"));
    }

    fn down(&self, plan: &mut Plan) {
        for (table, columns) in
            [("content_published", &PUBLISHED_COLUMNS[..]), ("content_entries", &ENTRY_COLUMNS[..])]
        {
            for column in columns.iter().rev() {
                plan.alter_table(Alter::table(table).drop_column(*column));
            }
        }
    }
}
