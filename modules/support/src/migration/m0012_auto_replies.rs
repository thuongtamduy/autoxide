//! Nhật ký trả lời tự động (bước 53 mục 6): mỗi tin của người mua được trả lời tự động
//! nhiều nhất một lần (`message_ref` duy nhất), phản hồi "hữu ích / không đúng".

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::m0001_create_support::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_auto_replies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_auto_replies")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("thread", 100))
                .column(schema::string_len("message_ref", 100))
                .column(schema::string_len("source_kind", 16))
                .column(schema::uuid_null("macro_id"))
                .column(schema::string_len_null("intent", 100))
                .column(schema::integer("confidence_bp"))
                .column(schema::string_len_null("feedback", 16))
                .column(schema::uuid_null("reply_message_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let t = "support_auto_replies";
        index(plan, t, "support_auto_replies_message_unique", &["tenant_id", "message_ref"], true);
        index(
            plan,
            t,
            "support_auto_replies_org_idx",
            &["tenant_id", "org_id", "created_at"],
            false,
        );
        index(
            plan,
            t,
            "support_auto_replies_macro_idx",
            &["tenant_id", "macro_id", "feedback"],
            false,
        );
        index(plan, t, "support_auto_replies_thread_idx", &["tenant_id", "thread"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("support_auto_replies");
    }
}
