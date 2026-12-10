//! The one migration of module `privacy`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "privacy";

/// Bảng phụ của kernel: outbox event, hàng đợi job (job nhắc hạn `privacy.remind`).
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

const TABLES: [&str; 6] = [
    "privacy_purpose",
    "privacy_notice",
    "privacy_consent",
    "privacy_consent_state",
    "privacy_request",
    "privacy_breach",
];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_privacy"
    }

    fn up(&self, plan: &mut Plan) {
        consent_tables(plan);
        request_table(plan);
        breach_table(plan);
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in TABLES.iter().rev() {
            plan.drop_table(*table);
        }
    }
}

fn consent_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("privacy_purpose")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("key", 100))
            .column(schema::string_len("name", 200))
            .column(schema::text("description"))
            .column(schema::integer("version"))
            .column(schema::boolean("active"))
            .column(schema::uuid("controller_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Khoá duy nhất trong khách; module khác hỏi đồng ý theo khoá.
    plan.create_index(
        Index::unique("privacy_purpose_key_unique").on("privacy_purpose", ["tenant_id", "key"]),
    );
    // Danh sách mục đích, phân trang theo ID.
    plan.create_index(
        Index::new("privacy_purpose_list_idx").on("privacy_purpose", ["tenant_id", "id"]),
    );

    plan.create_table(
        Table::new("privacy_notice")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("purpose_id"))
            .column(schema::integer("version"))
            .column(schema::text("text"))
            .column(schema::text("data_kinds"))
            .column(schema::boolean("sensitive"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("created_by")),
    );
    // Mỗi phiên bản của một mục đích có đúng một nội dung; danh sách phiên bản phân trang theo ID.
    plan.create_index(
        Index::unique("privacy_notice_version_unique")
            .on("privacy_notice", ["tenant_id", "purpose_id", "version"]),
    );
    plan.create_index(
        Index::new("privacy_notice_list_idx")
            .on("privacy_notice", ["tenant_id", "purpose_id", "id"]),
    );

    plan.create_table(
        Table::new("privacy_consent")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("purpose_id"))
            .column(schema::integer("notice_version"))
            .column(schema::boolean("granted"))
            .column(schema::string_len("channel", 20))
            .column(schema::uuid_null("recorded_by"))
            .column(schema::string_len_null("evidence", 500))
            .column(schema::timestamp_with_time_zone("recorded_at")),
    );
    // Lịch sử đồng ý của một người, phân trang theo ID.
    plan.create_index(
        Index::new("privacy_consent_user_idx")
            .on("privacy_consent", ["tenant_id", "user_id", "id"]),
    );

    plan.create_table(
        Table::new("privacy_consent_state")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::uuid("purpose_id"))
            .column(schema::boolean("granted"))
            .column(schema::integer("notice_version"))
            .column(schema::string_len("channel", 20))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Một trạng thái cho mỗi (người, mục đích): đích của upsert, và câu hỏi "còn đồng ý không".
    plan.create_index(
        Index::unique("privacy_consent_state_unique")
            .on("privacy_consent_state", ["tenant_id", "user_id", "purpose_id"]),
    );
    plan.create_index(
        Index::new("privacy_consent_state_user_idx")
            .on("privacy_consent_state", ["tenant_id", "user_id", "id"]),
    );
}

fn request_table(plan: &mut Plan) {
    plan.create_table(
        Table::new("privacy_request")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("kind", 30))
            .column(schema::string_len("status", 20))
            .column(schema::text("details"))
            .column(schema::uuid_null("purpose_id"))
            .column(schema::string_len("channel", 20))
            .column(schema::uuid_null("submitted_by"))
            .column(schema::timestamp_with_time_zone("received_at"))
            .column(schema::timestamp_with_time_zone("respond_by"))
            .column(schema::timestamp_with_time_zone("due_at"))
            .column(schema::boolean("third_parties"))
            .column(schema::integer("extension_days"))
            .column(schema::string_len_null("extension_reason", 1000))
            .column(schema::timestamp_with_time_zone_null("responded_at"))
            .column(schema::uuid_null("assignee_id"))
            .column(schema::text_null("resolution"))
            .column(schema::timestamp_with_time_zone_null("closed_at"))
            .column(schema::uuid_null("closed_by"))
            .column(schema::timestamp_with_time_zone_null("remind_at"))
            .column(schema::string_len("rule_version", 10))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Ba danh sách: mọi yêu cầu, theo trạng thái, theo chủ thể — mỗi cái một index khớp (lọc + sắp theo ID).
    plan.create_index(
        Index::new("privacy_request_list_idx").on("privacy_request", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("privacy_request_status_idx")
            .on("privacy_request", ["tenant_id", "status", "id"]),
    );
    plan.create_index(
        Index::new("privacy_request_user_idx")
            .on("privacy_request", ["tenant_id", "user_id", "id"]),
    );
    // Job nhắc quét MỌI khách của database theo `remind_at` (một job mỗi database): index quét toàn database; chỉ dòng
    // còn việc để nhắc.
    plan.create_index(
        Index::new("privacy_request_remind_sweep_idx")
            .on("privacy_request", ["remind_at", "id"])
            .filter("remind_at IS NOT NULL"),
    );
}

fn breach_table(plan: &mut Plan) {
    plan.create_table(
        Table::new("privacy_breach")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("title", 200))
            .column(schema::text("description"))
            .column(schema::string_len("severity", 10))
            .column(schema::text("data_kinds"))
            .column(schema::boolean("sensitive"))
            .column(schema::boolean("special_data"))
            .column(schema::big_integer_null("subjects_affected"))
            .column(schema::big_integer_null("records_affected"))
            .column(schema::timestamp_with_time_zone_null("occurred_at"))
            .column(schema::timestamp_with_time_zone("detected_at"))
            .column(schema::text("consequences"))
            .column(schema::text("measures"))
            .column(schema::string_len("contact", 500))
            .column(schema::string_len("status", 20))
            .column(schema::timestamp_with_time_zone("authority_due_at"))
            .column(schema::timestamp_with_time_zone_null("authority_notified_at"))
            .column(schema::string_len_null("authority_reference", 200))
            .column(schema::timestamp_with_time_zone_null("subjects_due_at"))
            .column(schema::timestamp_with_time_zone_null("subjects_notified_at"))
            .column(schema::string_len_null("subjects_notice_method", 20))
            .column(schema::timestamp_with_time_zone_null("remind_at"))
            .column(schema::string_len("rule_version", 10))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("closed_at")),
    );
    plan.create_index(
        Index::new("privacy_breach_list_idx").on("privacy_breach", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("privacy_breach_status_idx").on("privacy_breach", ["tenant_id", "status", "id"]),
    );
    plan.create_index(
        Index::new("privacy_breach_remind_sweep_idx")
            .on("privacy_breach", ["remind_at", "id"])
            .filter("remind_at IS NOT NULL"),
    );
}
