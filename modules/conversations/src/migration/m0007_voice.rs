//! Bảng gọi điện trong chat (bước 61): đường dây của nút, yêu cầu gọi lại, cuộc gọi, event
//! webhook của nhà cung cấp. Mọi bảng có `tenant_id` đứng đầu khoá và index; trạng thái là chuỗi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_voice"
    }

    fn up(&self, plan: &mut Plan) {
        let l = "conversations_voice_lines";
        plan.create_table(
            Table::new(l)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("provider", 32))
                // Số công khai của cửa hàng, E.164.
                .column(schema::string_len("hotline", 32))
                // Băm của token trong đường dẫn webhook (token chỉ hiện một lần).
                .column(schema::string_len("line_token_hash", 64))
                // Ghi âm: tắt mặc định.
                .column(schema::boolean("recording_enabled"))
                // JSON giờ nhận gọi lại theo thứ (giờ của nút), mặc định 08:00–20:00 mỗi ngày.
                .column(schema::text("callback_hours"))
                // Phút lệch UTC của giờ nhận gọi lại.
                .column(schema::integer("utc_offset_minutes"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, l, "conversations_voice_lines_org_unique", &["tenant_id", "org_id"], true);
        index(
            plan,
            l,
            "conversations_voice_lines_token_idx",
            &["tenant_id", "line_token_hash"],
            false,
        );
        let c = "conversations_callback_requests";
        plan.create_table(
            Table::new(c)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("thread_id"))
                .column(schema::uuid_null("requester_user_id"))
                .column(schema::string_len("client_id", 100))
                // Số người mua: chỉ dạng mã hoá theo khách (`seal`) và dạng che.
                .column(schema::text_null("phone_sealed"))
                .column(schema::string_len("phone_masked", 32))
                // `account` / `otp`.
                .column(schema::string_len("phone_source", 16))
                .column(schema::timestamp_with_time_zone("window_start"))
                .column(schema::timestamp_with_time_zone("window_end"))
                .column(schema::timestamp_with_time_zone_null("recording_ack_at"))
                // `open` / `calling` / `done` / `cancelled` / `expired`.
                .column(schema::string_len("status", 16))
                // `= thread_id` khi `open` / `calling`, NULL khi không: một yêu cầu mở mỗi cuộc.
                .column(schema::string_len_null("open_key", 64))
                .column(schema::uuid_null("assigned_user_id"))
                .column(schema::integer("attempts"))
                .column(schema::uuid_null("last_call_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            c,
            "conversations_callback_requests_client_unique",
            &["tenant_id", "thread_id", "client_id"],
            true,
        );
        index(
            plan,
            c,
            "conversations_callback_requests_open_unique",
            &["tenant_id", "open_key"],
            true,
        );
        index(
            plan,
            c,
            "conversations_callback_requests_org_idx",
            &["tenant_id", "org_id", "status", "window_start"],
            false,
        );
        let k = "conversations_calls";
        plan.create_table(
            Table::new(k)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("thread_id"))
                .column(schema::uuid_null("callback_id"))
                // `inbound` / `outbound`.
                .column(schema::string_len("direction", 16))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len_null("provider_call_id", 200))
                .column(schema::uuid_null("agent_user_id"))
                .column(schema::uuid_null("caller_user_id"))
                .column(schema::timestamp_with_time_zone_null("started_at"))
                .column(schema::timestamp_with_time_zone_null("answered_at"))
                .column(schema::timestamp_with_time_zone_null("ended_at"))
                .column(schema::integer_null("duration_seconds"))
                .column(schema::boolean("recording_enabled"))
                .column(schema::timestamp_with_time_zone_null("recording_ack_at"))
                .column(schema::string_len_null("provider_recording_id", 200))
                // Khoá trong `Storage` của khách.
                .column(schema::string_len_null("recording_ref", 300))
                .column(schema::timestamp_with_time_zone_null("recording_expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            k,
            "conversations_calls_provider_unique",
            &["tenant_id", "provider", "provider_call_id"],
            true,
        );
        index(
            plan,
            k,
            "conversations_calls_thread_idx",
            &["tenant_id", "thread_id", "created_at"],
            false,
        );
        index(
            plan,
            k,
            "conversations_calls_org_idx",
            &["tenant_id", "org_id", "created_at", "id"],
            false,
        );
        index(
            plan,
            k,
            "conversations_calls_recording_idx",
            &["tenant_id", "recording_expires_at"],
            false,
        );
        let e = "conversations_voice_events";
        plan.create_table(
            Table::new(e)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_event_id", 200))
                .column(schema::uuid_null("call_id"))
                // Thông báo đã đọc từ webhook (JSON chuẩn hoá) và thân nguyên văn đã kiểm chữ ký.
                .column(schema::text("notification"))
                .column(schema::text("body"))
                // `received` / `processed` / `failed`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("received_at")),
        );
        index(
            plan,
            e,
            "conversations_voice_events_unique",
            &["tenant_id", "provider", "provider_event_id"],
            true,
        );
        index(
            plan,
            e,
            "conversations_voice_events_status_idx",
            &["tenant_id", "status", "received_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "conversations_voice_events",
            "conversations_calls",
            "conversations_callback_requests",
            "conversations_voice_lines",
        ] {
            plan.drop_table(table);
        }
    }
}
