//! Bảng của module `forms`. Mọi bảng tên `forms_…`; ID là UUIDv7 sinh trong ứng dụng; JSON lưu
//! dạng chữ (cùng kiểu trên SQLite và Postgres). Không foreign key, kể cả trong module: service
//! xoá dòng con cùng transaction, nên hai database xử như nhau.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(
    plan: &mut Plan,
    table: &'static str,
    name: &'static str,
    columns: &[&'static str],
    unique: bool,
) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_forms"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("forms_forms")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("status", 16))
                .column(schema::text("fields"))
                .column(schema::integer("version"))
                .column(schema::text("allowed_origins"))
                .column(schema::text("success_message"))
                .column(schema::text("notify_emails"))
                .column(schema::string_len_null("reply_to_field", 64))
                .column(schema::integer_null("ip_limit_per_hour"))
                .column(schema::integer_null("email_limit_per_hour"))
                .column(schema::integer_null("retention_days"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "forms_forms", "forms_forms_key_unique", &["key"], true);
        index(plan, "forms_forms", "forms_forms_status_idx", &["status", "id"], false);
        index(plan, "forms_forms", "forms_forms_created_by_idx", &["created_by"], false);
        plan.create_table(
            Table::new("forms_form_versions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("form_id"))
                .column(schema::integer("version"))
                .column(schema::text("fields"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "forms_form_versions",
            "forms_form_versions_unique",
            &["form_id", "version"],
            true,
        );
        plan.create_table(
            Table::new("forms_submissions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("form_id"))
                .column(schema::integer("form_version"))
                .column(schema::text("data"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("spam_reason", 255))
                .column(schema::string_len_null("email", 320))
                .column(schema::string_len_null("locale", 8))
                .column(schema::text_null("page_url"))
                .column(schema::text_null("referrer"))
                .column(schema::text_null("user_agent"))
                .column(schema::string_len_null("ip_fingerprint", 64))
                .column(schema::text_null("consent"))
                .column(schema::string_len("content_hash", 64))
                .column(schema::text("search_key"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Hộp thư của một form (cursor theo ID, lọc trạng thái).
        index(
            plan,
            "forms_submissions",
            "forms_submissions_inbox_idx",
            &["form_id", "status", "id"],
            false,
        );
        index(plan, "forms_submissions", "forms_submissions_form_idx", &["form_id", "id"], false);
        // Xuất / xoá theo email.
        index(plan, "forms_submissions", "forms_submissions_email_idx", &["email"], false);
        // Dò bài trùng.
        index(
            plan,
            "forms_submissions",
            "forms_submissions_hash_idx",
            &["form_id", "content_hash", "created_at"],
            false,
        );
        // Job dọn theo thời hạn.
        index(
            plan,
            "forms_submissions",
            "forms_submissions_retention_idx",
            &["status", "created_at"],
            false,
        );
        index(plan, "forms_submissions", "forms_submissions_created_idx", &["created_at"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["forms_submissions", "forms_form_versions", "forms_forms"] {
            plan.drop_table(table);
        }
    }
}
