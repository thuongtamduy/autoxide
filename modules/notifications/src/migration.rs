//! Migration của module `notifications`. Đã commit thì không sửa — thêm migration mới vào cuối
//! [`all`]. Mọi bảng là cấp khách hàng; index bắt đầu bằng `tenant_id`, trừ index của job dọn dẹp quét
//! cả database (`…_sweep_idx`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table as PlanTable};

mod m0010_list_indexes;
mod m0011_template_ids;
mod m0012_drop_old_templates;
mod m0013_inbox_states;
mod m0014_drop_marketing;
mod m0015_drop_zns;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateNotifications),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "notifications"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "notifications"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("notifications")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "notifications"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "notifications"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("notifications")],
        ),
        // Bảng `notifications_throttle`: giới hạn số tin mỗi người nhận mỗi giờ.
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0007_create_throttle",
            "notifications",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0008_tenancy_throttle",
            vec![autoxide_kernel::unstable::throttle::tenant_table("notifications")],
        ),
        // Mẫu khách tự soạn có nháp / xuất bản / quay lại và thương hiệu của mail.
        Box::new(CreateTemplateVersions),
        // Index cho danh sách có phân trang (bước 70 P9).
        Box::new(m0010_list_indexes::Migration),
        // Cột `id` (UUIDv7) của câu thay thế mẫu, để phân trang bằng cursor (bước 70 P9).
        Box::new(m0011_template_ids::Migration),
        // Bỏ câu thay thế cũ: mẫu có nháp / xuất bản là cách duy nhất đổi nội dung tin.
        Box::new(m0012_drop_old_templates::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "notifications",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Hộp thư: lý do nhận, trạng thái xong / lưu, bộ lọc đã lưu (bước 52).
        Box::new(m0013_inbox_states::Migration),
        // Bỏ nhóm tin quảng cáo: bảng tin mời và cột chỉ tin quảng cáo dùng (thu gọn core).
        Box::new(m0014_drop_marketing::Migration),
        // Bỏ kênh Zalo ZNS: tin còn chờ huỷ, tuỳ chọn và mẫu của kênh, cột mã mẫu ZNS (thu gọn core).
        Box::new(m0015_drop_zns::Migration),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique {
            autoxide_kernel::migration::Index::unique(name)
        } else {
            autoxide_kernel::migration::Index::new(name)
        })
        .on(table, columns),
    );
}

struct CreateNotifications;

impl autoxide_kernel::migration::Migration for CreateNotifications {
    fn name(&self) -> &'static str {
        "m0001_create_notifications"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_messages")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 100))
                .column(schema::string_len("category", 16))
                .column(schema::string_len("channel", 16))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len_null("address", 320))
                .column(schema::string_len("purpose", 64))
                .column(schema::string_len("locale", 16))
                .column(schema::text("params"))
                .column(schema::string_len_null("link", 2000))
                .column(schema::string_len("status", 16))
                .column(schema::string_len("skip_reason", 32))
                .column(schema::timestamp_with_time_zone_null("not_before"))
                .column(schema::integer("attempts"))
                .column(schema::string_len_null("provider_reference", 200))
                .column(schema::string_len_null("error_code", 64))
                .column(schema::string_len_null("unsubscribe_token_hash", 64))
                .column(schema::string_len("dedupe_key", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("sent_at")),
        );
        let messages = "notifications_messages";
        index(
            plan,
            messages,
            "notifications_messages_dedupe_idx",
            &["tenant_id", "dedupe_key", "channel"],
            true,
        );
        index(
            plan,
            messages,
            "notifications_messages_user_idx",
            &["tenant_id", "user_id", "id"],
            false,
        );
        index(
            plan,
            messages,
            "notifications_messages_status_idx",
            &["tenant_id", "status", "not_before"],
            false,
        );
        index(
            plan,
            messages,
            "notifications_messages_unsubscribe_idx",
            &["tenant_id", "unsubscribe_token_hash"],
            false,
        );
        index(plan, messages, "notifications_messages_retention_sweep_idx", &["created_at"], false);
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_inbox")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("kind", 100))
                .column(schema::string_len("category", 16))
                .column(schema::string_len("title", 300))
                .column(schema::text("body"))
                .column(schema::string_len_null("link", 2000))
                .column(schema::timestamp_with_time_zone_null("read_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let inbox = "notifications_inbox";
        index(plan, inbox, "notifications_inbox_user_idx", &["tenant_id", "user_id", "id"], false);
        index(
            plan,
            inbox,
            "notifications_inbox_unread_idx",
            &["tenant_id", "user_id", "read_at"],
            false,
        );
        index(plan, inbox, "notifications_inbox_retention_sweep_idx", &["created_at"], false);
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_preferences")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("target", 120))
                .column(schema::string_len("channel", 16))
                .column(schema::boolean("enabled"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "user_id", "target", "channel"]),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_templates")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 100))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 300))
                .column(schema::text("body"))
                .column(schema::string_len("short", 500))
                .column(schema::string_len_null("zns_template_id", 64))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "kind", "channel", "locale"]),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_push_subscriptions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("endpoint", 2000))
                .column(schema::string_len("endpoint_key", 64))
                .column(schema::string_len("p256dh", 200))
                .column(schema::text("auth_secret"))
                .column(schema::string_len_null("user_agent", 300))
                .column(schema::integer("failures"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at")),
        );
        let subs = "notifications_push_subscriptions";
        index(
            plan,
            subs,
            "notifications_push_subscriptions_endpoint_idx",
            &["tenant_id", "endpoint_key"],
            true,
        );
        index(
            plan,
            subs,
            "notifications_push_subscriptions_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_device_tokens")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("platform", 16))
                .column(schema::text("token"))
                .column(schema::string_len("token_key", 64))
                .column(schema::string_len("app_id", 200))
                .column(schema::string_len_null("locale", 16))
                .column(schema::integer("failures"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at")),
        );
        let devices = "notifications_device_tokens";
        index(
            plan,
            devices,
            "notifications_device_tokens_token_idx",
            &["tenant_id", "token_key"],
            true,
        );
        index(
            plan,
            devices,
            "notifications_device_tokens_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_invitations")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("subject_key", 64))
                .column(schema::timestamp_with_time_zone("sent_at"))
                .primary_key(["tenant_id", "channel", "subject_key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "notifications_invitations",
            "notifications_device_tokens",
            "notifications_push_subscriptions",
            "notifications_templates",
            "notifications_preferences",
            "notifications_inbox",
            "notifications_messages",
        ] {
            plan.drop_table(table);
        }
    }
}

/// Mẫu khách tự soạn (cú pháp của bộ dựng mẫu kernel): bản nháp, các bản đã xuất bản (không đổi
/// sau khi ghi), bản đang dùng, và thương hiệu của mail HTML.
struct CreateTemplateVersions;

/// Cột nội dung chung của bản nháp và bản đã xuất bản.
fn template_content(table: PlanTable) -> PlanTable {
    table
        .column(schema::string_len("subject", 300))
        .column(schema::text("body_text"))
        .column(schema::text_null("body_html"))
        .column(schema::string_len("short", 500))
        .column(schema::string_len_null("zns_template_id", 64))
}

impl autoxide_kernel::migration::Migration for CreateTemplateVersions {
    fn name(&self) -> &'static str {
        "m0009_create_template_versions"
    }

    fn up(&self, plan: &mut Plan) {
        let drafts = PlanTable::new("notifications_template_drafts")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("channel", 16))
            .column(schema::string_len("locale", 16));
        plan.create_table(
            template_content(drafts)
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "kind", "channel", "locale"]),
        );
        let versions = PlanTable::new("notifications_template_versions")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("channel", 16))
            .column(schema::string_len("locale", 16))
            .column(schema::integer("version"));
        plan.create_table(
            template_content(versions)
                .column(schema::uuid_null("published_by"))
                .column(schema::timestamp_with_time_zone("published_at")),
        );
        index(
            plan,
            "notifications_template_versions",
            "notifications_template_versions_key_idx",
            &["tenant_id", "kind", "channel", "locale", "version"],
            true,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_template_live")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 100))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::integer("version"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "kind", "channel", "locale"]),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("notifications_branding")
                .column(schema::pk_uuid("tenant_id"))
                .column(schema::string_len_null("brand_name", 100))
                .column(schema::string_len_null("logo_url", 2000))
                .column(schema::string_len("primary_color", 7))
                .column(schema::string_len("background_color", 7))
                .column(schema::string_len_null("footer_text", 1000))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "notifications_branding",
            "notifications_template_live",
            "notifications_template_versions",
            "notifications_template_drafts",
        ] {
            plan.drop_table(table);
        }
    }
}
