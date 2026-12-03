//! Bản nháp trả lời (gợi ý AI, bước 53 mục 5): chỉ nhân viên thấy, không bao giờ tự gửi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::m0001_create_support::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_drafts"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_reply_drafts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("ticket_id"))
                .column(schema::text("body"))
                .column(schema::boolean("ai_assisted"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("used_at")),
        );
        index(
            plan,
            "support_reply_drafts",
            "support_reply_drafts_ticket_idx",
            &["tenant_id", "ticket_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("support_reply_drafts");
    }
}
