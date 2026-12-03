//! Bảng của module `newsletter`. Mọi bảng tên `newsletter_…`; ID là UUIDv7 sinh trong ứng dụng;
//! JSON lưu dạng chữ (cùng kiểu trên SQLite và Postgres). Không foreign key, kể cả trong module:
//! service xoá dòng con cùng transaction, nên hai database xử như nhau.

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
        "m0001_create_newsletter"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("newsletter_lists")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("key", 64))
                .column(schema::text("name"))
                .column(schema::text("description"))
                .column(schema::boolean("double_opt_in"))
                .column(schema::boolean("public"))
                .column(schema::string_len("new_posts", 16))
                .column(schema::string_len_null("new_post_locale", 8))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "newsletter_lists", "newsletter_lists_key_unique", &["key"], true);
        index(plan, "newsletter_lists", "newsletter_lists_created_by_idx", &["created_by"], false);
        plan.create_table(
            Table::new("newsletter_subscribers")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("email", 320))
                .column(schema::string_len_null("name", 200))
                .column(schema::string_len("locale", 8))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("blocked_reason", 255))
                .column(schema::text("attributes"))
                .column(schema::integer("soft_bounces"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một người một dòng; tìm, xuất, xoá theo email.
        index(
            plan,
            "newsletter_subscribers",
            "newsletter_subscribers_email_unique",
            &["email"],
            true,
        );
        index(
            plan,
            "newsletter_subscribers",
            "newsletter_subscribers_created_idx",
            &["created_at"],
            false,
        );
        plan.create_table(
            Table::new("newsletter_subscriptions")
                .column(schema::uuid("subscriber_id"))
                .column(schema::uuid("list_id"))
                .column(schema::string_len("status", 16))
                .column(schema::text_null("consent"))
                .column(schema::string_len_null("hold_reason", 255))
                .column(schema::timestamp_with_time_zone("requested_at"))
                .column(schema::timestamp_with_time_zone_null("confirmed_at"))
                .column(schema::timestamp_with_time_zone_null("unsubscribed_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["subscriber_id", "list_id"]),
        );
        // Chụp người nhận của một danh sách theo keyset (`subscriber_id`), lọc trạng thái.
        index(
            plan,
            "newsletter_subscriptions",
            "newsletter_subscriptions_list_idx",
            &["list_id", "status", "subscriber_id"],
            false,
        );
        // Job dọn đăng ký chưa xác nhận.
        index(
            plan,
            "newsletter_subscriptions",
            "newsletter_subscriptions_status_idx",
            &["status", "requested_at"],
            false,
        );
        plan.create_table(
            Table::new("newsletter_campaigns")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("list_id"))
                .column(schema::string_len("subject", 255))
                .column(schema::string_len_null("preheader", 255))
                .column(schema::text("body_text"))
                .column(schema::text_null("body_html"))
                .column(schema::string_len("locale", 8))
                .column(schema::boolean("advertising"))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone_null("scheduled_at"))
                .column(schema::timestamp_with_time_zone_null("started_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at"))
                .column(schema::timestamp_with_time_zone_null("prepared_at"))
                .column(schema::integer("run"))
                .column(schema::string_len_null("source", 32))
                .column(schema::string_len_null("source_ref", 128))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một bài một chiến dịch (cho mỗi danh sách), dù event "đã đăng" giao lại. Chiến dịch tạo
        // tay có `NULL` — hai database đều coi các `NULL` là khác nhau trong unique index.
        index(
            plan,
            "newsletter_campaigns",
            "newsletter_campaigns_source_unique",
            &["source", "source_ref"],
            true,
        );
        index(
            plan,
            "newsletter_campaigns",
            "newsletter_campaigns_status_idx",
            &["status", "id"],
            false,
        );
        index(
            plan,
            "newsletter_campaigns",
            "newsletter_campaigns_list_idx",
            &["list_id", "id"],
            false,
        );
        index(
            plan,
            "newsletter_campaigns",
            "newsletter_campaigns_created_by_idx",
            &["created_by"],
            false,
        );
        plan.create_table(
            Table::new("newsletter_deliveries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("campaign_id"))
                .column(schema::uuid("subscriber_id"))
                .column(schema::string_len("status", 16))
                .column(schema::integer("attempts"))
                .column(schema::string_len_null("unsubscribe_token_hash", 64))
                .column(schema::timestamp_with_time_zone_null("claimed_at"))
                .column(schema::timestamp_with_time_zone_null("sent_at"))
                .column(schema::string_len_null("error", 255))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Mỗi người nhận một dòng: chụp lại không sinh dòng trùng.
        index(
            plan,
            "newsletter_deliveries",
            "newsletter_deliveries_unique",
            &["campaign_id", "subscriber_id"],
            true,
        );
        // Link huỷ đăng ký trong mail.
        index(
            plan,
            "newsletter_deliveries",
            "newsletter_deliveries_token_unique",
            &["unsubscribe_token_hash"],
            true,
        );
        // Job gửi lấy các dòng `pending` của một chiến dịch; đếm tiến độ.
        index(
            plan,
            "newsletter_deliveries",
            "newsletter_deliveries_status_idx",
            &["campaign_id", "status", "id"],
            false,
        );
        // Giới hạn thư quảng cáo mỗi 24 giờ; xoá theo người đăng ký.
        index(
            plan,
            "newsletter_deliveries",
            "newsletter_deliveries_subscriber_idx",
            &["subscriber_id", "sent_at"],
            false,
        );
        plan.create_table(
            Table::new("newsletter_suppressions")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("email", 320))
                .column(schema::string_len("reason", 16))
                .column(schema::string_len_null("note", 255))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "newsletter_suppressions",
            "newsletter_suppressions_email_unique",
            &["email"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "newsletter_suppressions",
            "newsletter_deliveries",
            "newsletter_campaigns",
            "newsletter_subscriptions",
            "newsletter_subscribers",
            "newsletter_lists",
        ] {
            plan.drop_table(table);
        }
    }
}
