//! The one migration of module `notifications`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "notifications";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_notifications"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
        autoxide_kernel::unstable::throttle::create_table(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::throttle::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in [
            "notifications_template_versions",
            "notifications_template_live",
            "notifications_template_drafts",
            "notifications_push_subscriptions",
            "notifications_preferences",
            "notifications_messages",
            "notifications_inbox",
            "notifications_device_tokens",
            "notifications_branding",
            "notifications_delivery_settings",
        ] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("notifications_branding")
            .column(schema::pk_uuid("tenant_id"))
            .column(schema::string_len_null("brand_name", 100))
            .column(schema::string_len_null("logo_url", 2000))
            .column(schema::string_len("primary_color", 7))
            .column(schema::string_len("background_color", 7))
            .column(schema::string_len_null("footer_text", 1000))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_table(
        Table::new("notifications_delivery_settings")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len_null("quiet_start", 5))
            .column(schema::string_len_null("quiet_end", 5))
            .column(schema::string_len_null("time_zone", 64))
            .column(schema::string_len("digest", 16).default("off"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("notifications_device_tokens")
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
    plan.create_index(
        Index::unique("notifications_device_tokens_token_idx")
            .on("notifications_device_tokens", ["tenant_id", "token_key"]),
    );
    plan.create_index(
        Index::new("notifications_device_tokens_user_page_idx")
            .on("notifications_device_tokens", ["tenant_id", "user_id", "id"]),
    );
    plan.create_table(
        Table::new("notifications_inbox")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("category", 16))
            .column(schema::string_len("title", 300))
            .column(schema::text("body"))
            .column(schema::string_len_null("link", 2000))
            .column(schema::timestamp_with_time_zone_null("read_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::string_len("reason", 32).default("activity"))
            .column(schema::boolean("done").default(false))
            .column(schema::timestamp_with_time_zone_null("done_at"))
            .column(schema::boolean("saved").default(false)),
    );
    plan.create_index(
        Index::new("notifications_inbox_done_page_idx")
            .on("notifications_inbox", ["tenant_id", "user_id", "done", "id"]),
    );
    plan.create_index(
        Index::new("notifications_inbox_done_sweep_idx").on("notifications_inbox", ["done_at"]),
    );
    plan.create_index(
        Index::new("notifications_inbox_retention_sweep_idx")
            .on("notifications_inbox", ["created_at"]),
    );
    plan.create_index(
        Index::new("notifications_inbox_saved_page_idx")
            .on("notifications_inbox", ["tenant_id", "user_id", "saved", "id"]),
    );
    plan.create_index(
        Index::new("notifications_inbox_unread_idx")
            .on("notifications_inbox", ["tenant_id", "user_id", "read_at"]),
    );
    plan.create_index(
        Index::new("notifications_inbox_user_idx")
            .on("notifications_inbox", ["tenant_id", "user_id", "id"]),
    );
    plan.create_table(
        Table::new("notifications_messages")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("category", 16))
            .column(schema::string_len("channel", 16))
            .column(schema::uuid_null("user_id"))
            .column(schema::string_len_null("address", 320))
            .column(schema::string_len("locale", 16))
            .column(schema::text("params"))
            .column(schema::string_len_null("link", 2000))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("skip_reason", 32))
            .column(schema::integer("attempts"))
            .column(schema::string_len_null("provider_reference", 200))
            .column(schema::string_len_null("error_code", 64))
            .column(schema::string_len("dedupe_key", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("sent_at"))
            .column(schema::string_len("reason", 32).default("activity"))
            .column(schema::timestamp_with_time_zone_null("deliver_after")),
    );
    // Gom tin (digest): job gom đọc tin `batched` của một người.
    plan.create_index(
        Index::new("notifications_messages_user_status_idx")
            .on("notifications_messages", ["tenant_id", "user_id", "status"]),
    );
    plan.create_index(
        Index::unique("notifications_messages_dedupe_idx")
            .on("notifications_messages", ["tenant_id", "dedupe_key", "channel"]),
    );
    plan.create_index(
        Index::new("notifications_messages_retention_sweep_idx")
            .on("notifications_messages", ["created_at"]),
    );
    plan.create_index(
        Index::new("notifications_messages_status_idx")
            .on("notifications_messages", ["tenant_id", "status"]),
    );
    plan.create_index(
        Index::new("notifications_messages_user_idx")
            .on("notifications_messages", ["tenant_id", "user_id", "id"]),
    );
    plan.create_table(
        Table::new("notifications_preferences")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            .column(schema::string_len("target", 120))
            .column(schema::string_len("channel", 16))
            .column(schema::boolean("enabled"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "user_id", "target", "channel"]),
    );
    plan.create_table(
        Table::new("notifications_push_subscriptions")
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
    plan.create_index(
        Index::unique("notifications_push_subscriptions_endpoint_idx")
            .on("notifications_push_subscriptions", ["tenant_id", "endpoint_key"]),
    );
    plan.create_index(
        Index::new("notifications_push_subscriptions_user_idx")
            .on("notifications_push_subscriptions", ["tenant_id", "user_id"]),
    );
    plan.create_table(
        Table::new("notifications_template_drafts")
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("channel", 16))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("subject", 300))
            .column(schema::text("body_text"))
            .column(schema::text_null("body_html"))
            .column(schema::string_len("short", 500))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "kind", "channel", "locale"]),
    );
    plan.create_table(
        Table::new("notifications_template_live")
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
        Table::new("notifications_template_versions")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("kind", 100))
            .column(schema::string_len("channel", 16))
            .column(schema::string_len("locale", 16))
            .column(schema::integer("version"))
            .column(schema::string_len("subject", 300))
            .column(schema::text("body_text"))
            .column(schema::text_null("body_html"))
            .column(schema::string_len("short", 500))
            .column(schema::uuid_null("published_by"))
            .column(schema::timestamp_with_time_zone("published_at")),
    );
    plan.create_index(Index::unique("notifications_template_versions_key_idx").on(
        "notifications_template_versions",
        ["tenant_id", "kind", "channel", "locale", "version"],
    ));
}
