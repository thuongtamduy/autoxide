//! Bảng phiếu, tin nhắn và liên kết của module `support` (bước 53). Mọi bảng mang `tenant_id`
//! đứng đầu mọi index; không foreign key sang bảng của module khác — chỉ giữ ID.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

pub(crate) fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_support"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_tickets")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("number", 32))
                // Người hỏi: tài khoản, hay email / số điện thoại của khách vãng lai.
                .column(schema::uuid_null("requester_user_id"))
                .column(schema::string_len_null("requester_email", 320))
                .column(schema::string_len_null("requester_phone", 32))
                .column(schema::string_len("requester_name", 200))
                .column(schema::string_len_null("locale", 16))
                .column(schema::timestamp_with_time_zone_null("verified_at"))
                // Token phiếu (chỉ bản băm) và mã xác thực một lần đang chờ (bản băm).
                .column(schema::string_len_null("token_hash", 64))
                .column(schema::string_len_null("otp_hash", 64))
                .column(schema::timestamp_with_time_zone_null("otp_expires_at"))
                .column(schema::integer("otp_attempts"))
                .column(schema::string_len("category", 64))
                .column(schema::string_len("priority", 16))
                .column(schema::string_len("status", 32))
                .column(schema::string_len_null("resolution", 32))
                .column(schema::string_len("subject", 200))
                .column(schema::string_len("channel", 32))
                .column(schema::uuid_null("assignee_user_id"))
                .column(schema::uuid_null("team_id"))
                .column(schema::timestamp_with_time_zone_null("first_response_due_at"))
                .column(schema::timestamp_with_time_zone_null("resolve_due_at"))
                .column(schema::timestamp_with_time_zone_null("first_responded_at"))
                // Đồng hồ hạn trả lời đang dừng (chờ người mua) từ lúc này.
                .column(schema::timestamp_with_time_zone_null("sla_paused_at"))
                .column(schema::timestamp_with_time_zone_null("solved_at"))
                .column(schema::timestamp_with_time_zone_null("closed_at"))
                .column(schema::boolean("breached"))
                .column(schema::uuid_null("case_id"))
                .column(schema::uuid_null("dispute_id"))
                .column(schema::uuid_null("follow_up_of"))
                .column(schema::boolean("escalated_to_platform"))
                .column(schema::small_integer_null("satisfaction"))
                .column(schema::string_len_null("satisfaction_note", 1000))
                // Trả lời tự động: người mua bấm "gặp nhân viên", số lần tự động liên tiếp.
                .column(schema::boolean("auto_reply_paused"))
                .column(schema::integer("auto_replies_in_row"))
                .column(schema::timestamp_with_time_zone("last_message_at"))
                .column(schema::string_len_null("reference", 300))
                .column(schema::string("search_key"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let t = "support_tickets";
        index(plan, t, "support_tickets_number_unique", &["tenant_id", "number"], true);
        index(plan, t, "support_tickets_reference_unique", &["tenant_id", "reference"], true);
        index(plan, t, "support_tickets_org_idx", &["tenant_id", "org_id", "status", "id"], false);
        index(
            plan,
            t,
            "support_tickets_assignee_idx",
            &["tenant_id", "assignee_user_id", "status", "id"],
            false,
        );
        index(
            plan,
            t,
            "support_tickets_requester_idx",
            &["tenant_id", "requester_user_id", "id"],
            false,
        );
        index(
            plan,
            t,
            "support_tickets_due_idx",
            &["tenant_id", "status", "resolve_due_at"],
            false,
        );
        index(plan, t, "support_tickets_email_idx", &["tenant_id", "requester_email"], false);
        index(plan, t, "support_tickets_phone_idx", &["tenant_id", "requester_phone"], false);
        plan.create_table(
            Table::new("support_messages")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("ticket_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("author_kind", 16))
                .column(schema::uuid_null("author_user_id"))
                .column(schema::text("body"))
                // Mảng JSON các ID của `media`, và người được nhắc tên trong ghi chú nội bộ.
                .column(schema::text("media_ids"))
                .column(schema::text("mentions"))
                .column(schema::timestamp_with_time_zone_null("hidden_at"))
                .column(schema::uuid_null("hidden_by"))
                .column(schema::string_len_null("hidden_reason", 500))
                .column(schema::boolean("ai_assisted"))
                .column(schema::boolean("auto_reply"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "support_messages",
            "support_messages_ticket_idx",
            &["tenant_id", "ticket_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("support_links")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("ticket_id"))
                .column(schema::string_len("target", 300))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "ticket_id", "target"]),
        );
        index(plan, "support_links", "support_links_target_idx", &["tenant_id", "target"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["support_links", "support_messages", "support_tickets"] {
            plan.drop_table(table);
        }
    }
}
