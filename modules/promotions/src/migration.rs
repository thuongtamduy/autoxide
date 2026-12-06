//! Migration của module `promotions`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//!
//! Bảng cấp khách hàng có `tenant_id`, unique và index bắt đầu bằng nó (bước 33). Phần trăm lưu
//! `integer` basis point (1% = 100); tiền `*_minor` (`big_integer`) + mã tiền tệ; JSON lưu trong
//! `text`; ngày theo múi giờ cửa hàng lưu chuỗi `YYYY-MM-DD` — chạy được trên cả SQLite và
//! Postgres.
//!
//! `promotions_legal_packs`, `promotions_legal_limits`, `promotions_notice_rules` là bảng **mặt
//! điều khiển**: dữ liệu luật dùng chung mọi khách, không có `tenant_id`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan};

mod m0009_list_indexes;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreatePromotions),
        // Bảng `promotions_events` (transactional outbox) và `promotions_jobs`, định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "promotions"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "promotions"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("promotions")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "promotions"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "promotions"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("promotions")],
        ),
        // Bảng `promotions_throttle`: giới hạn số lần thử mã nhận voucher.
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0007_create_throttle",
            "promotions",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0008_tenancy_throttle",
            vec![autoxide_kernel::unstable::throttle::tenant_table("promotions")],
        ),
        Box::new(m0009_list_indexes::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "promotions",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

/// Bảng cấp khách có khoá chính `id` (UUIDv7 sinh trong ứng dụng) và `tenant_id`.
fn table(name: &str) -> autoxide_kernel::migration::Table {
    autoxide_kernel::migration::Table::new(name)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
}

/// Bảng con của một chương trình: `id`, `tenant_id`, `promotion_id`.
fn child(name: &str) -> autoxide_kernel::migration::Table {
    table(name).column(schema::uuid("promotion_id"))
}

struct CreatePromotions;

/// Bảng của [`CreatePromotions`], theo thứ tự tạo (xoá theo thứ tự ngược).
const TABLES: [&str; 26] = [
    "promotions_promotions",
    "promotions_translations",
    "promotions_targets",
    "promotions_customer_groups",
    "promotions_channels",
    "promotions_conditions",
    "promotions_schedules",
    "promotions_tiers",
    "promotions_gift_options",
    "promotions_codes",
    "promotions_vouchers",
    "promotions_flash_items",
    "promotions_funding",
    "promotions_participations",
    "promotions_customer_usage",
    "promotions_daily_usage",
    "promotions_redemptions",
    "promotions_redemption_holds",
    "promotions_stats_daily",
    "promotions_revisions",
    "promotions_versions",
    "promotions_notices",
    "promotions_reminders",
    "promotions_legal_packs",
    "promotions_legal_limits",
    "promotions_notice_rules",
];

impl autoxide_kernel::migration::Migration for CreatePromotions {
    fn name(&self) -> &'static str {
        "m0001_create_promotions"
    }

    fn up(&self, plan: &mut Plan) {
        create_programs(plan);
        create_rules(plan);
        create_access(plan);
        create_counters(plan);
        create_history(plan);
        create_legal(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for name in TABLES.iter().rev() {
            plan.drop_table(*name);
        }
    }
}

/// Chương trình và bản dịch.
fn create_programs(plan: &mut Plan) {
    // Chương trình là luật. Mọi số tiền của chương trình cùng `currency`. `version`: số
    // phiên bản hiện tại (`promotions_versions`).
    let mut promotions = table("promotions_promotions");
    promotions = promotions
        .column(schema::uuid("org_id"))
        .column(schema::string_len("kind", 16))
        .column(schema::string_len("scope", 16))
        .column(schema::string_len("trigger", 16))
        .column(schema::string_len("status", 16))
        .column(schema::string_len("currency", 3))
        .column(schema::integer_null("value_bp"))
        .column(schema::big_integer_null("value_minor"))
        .column(schema::big_integer_null("min_order_minor"))
        .column(schema::integer_null("min_quantity"))
        .column(schema::big_integer_null("max_discount_minor"))
        .column(schema::integer_null("buy_quantity"))
        .column(schema::integer_null("get_quantity"))
        .column(schema::string_len_null("reward_selection", 16))
        .column(schema::integer_null("reward_value_bp"))
        .column(schema::integer_null("max_applications"))
        .column(schema::integer_null("bundle_quantity"))
        .column(schema::big_integer_null("bundle_price_minor"))
        .column(schema::integer_null("max_add_on_quantity"))
        .column(schema::integer_null("gift_quantity"))
        .column(schema::boolean("first_order_only"))
        .column(schema::timestamp_with_time_zone("starts_at"))
        .column(schema::timestamp_with_time_zone("ends_at"))
        .column(schema::integer("priority"))
        .column(schema::string_len("exclusivity", 16))
        .column(schema::string_len("combines_with", 64))
        .column(schema::boolean("stop_after"))
        .column(schema::big_integer_null("usage_limit"))
        .column(schema::big_integer("usage_count"))
        .column(schema::big_integer_null("per_customer_limit"))
        .column(schema::string_len("per_customer_period", 16))
        .column(schema::big_integer_null("daily_usage_limit"))
        .column(schema::big_integer_null("budget_minor"))
        .column(schema::big_integer("budget_used_minor"))
        .column(schema::boolean("return_usage_on_cancel"))
        .column(schema::string_len("gift_return_policy", 24))
        .column(schema::string_len("program_kind", 24))
        .column(schema::big_integer_null("voucher_quota"))
        .column(schema::big_integer("issued_count"))
        .column(schema::integer_null("per_user_claim_limit"))
        .column(schema::integer_null("voucher_valid_days"))
        .column(schema::boolean("claimable"))
        .column(schema::boolean("claim_requires_verified_phone"))
        .column(schema::boolean("public"))
        .column(schema::integer("version"))
        .column(schema::uuid_null("created_by"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .column(schema::timestamp_with_time_zone_null("activated_at"));
    plan.create_table(promotions);
    let t = "promotions_promotions";
    index(plan, t, "promotions_status_idx", &["tenant_id", "status", "starts_at"], false);
    // Job `promotions.tick` quét cả database (mọi khách) theo trạng thái và giờ.
    index(plan, t, "promotions_promotions_sweep_idx", &["status", "starts_at"], false);
    index(plan, t, "promotions_org_idx", &["tenant_id", "org_id", "status", "id"], false);
    // Tiêu đề và điều kiện người mua đọc, theo ngôn ngữ.
    let mut translations = child("promotions_translations");
    translations = translations
        .column(schema::string_len("locale", 16))
        .column(schema::string_len("title", 200))
        .column(schema::text("terms"));
    plan.create_table(translations);
    index(
        plan,
        "promotions_translations",
        "promotions_translations_unique",
        &["tenant_id", "promotion_id", "locale"],
        true,
    );
}

/// Mục tiêu, nhóm khách, kênh, điều kiện, khung giờ, bậc, quà, flash sale, người trả tiền.
fn create_rules(plan: &mut Plan) {
    let mut targets = child("promotions_targets");
    targets = targets
        .column(schema::string_len("target_type", 16))
        .column(schema::uuid("target_id"))
        .column(schema::string_len("role", 16));
    plan.create_table(targets);
    let t = "promotions_targets";
    index(plan, t, "promotions_targets_promotion_idx", &["tenant_id", "promotion_id"], false);
    index(
        plan,
        t,
        "promotions_targets_target_idx",
        &["tenant_id", "target_type", "target_id"],
        false,
    );
    let mut groups = child("promotions_customer_groups");
    groups = groups.column(schema::uuid("group_id"));
    plan.create_table(groups);
    index(
        plan,
        "promotions_customer_groups",
        "promotions_customer_groups_unique",
        &["tenant_id", "promotion_id", "group_id"],
        true,
    );
    let mut channels = child("promotions_channels");
    channels = channels.column(schema::string_len("channel", 64));
    plan.create_table(channels);
    index(
        plan,
        "promotions_channels",
        "promotions_channels_unique",
        &["tenant_id", "promotion_id", "channel"],
        true,
    );
    // Điều kiện mở rộng: `values` là mảng JSON; biên dịch thành struct khi nạp.
    let mut conditions = child("promotions_conditions");
    conditions = conditions
        .column(schema::string_len("kind", 32))
        .column(schema::string_len("operator", 8))
        .column(schema::text("values"));
    plan.create_table(conditions);
    index(
        plan,
        "promotions_conditions",
        "promotions_conditions_promotion_idx",
        &["tenant_id", "promotion_id"],
        false,
    );
    // Khung giờ theo múi giờ cửa hàng: `weekdays` bitmask (bit 0 = thứ Hai), phút trong ngày.
    let mut schedules = child("promotions_schedules");
    schedules = schedules
        .column(schema::integer("weekdays"))
        .column(schema::integer("start_minute"))
        .column(schema::integer("end_minute"));
    plan.create_table(schedules);
    index(
        plan,
        "promotions_schedules",
        "promotions_schedules_promotion_idx",
        &["tenant_id", "promotion_id"],
        false,
    );
    let mut tiers = child("promotions_tiers");
    tiers = tiers
        .column(schema::string_len("threshold_kind", 16))
        .column(schema::big_integer("threshold"))
        .column(schema::integer_null("value_bp"))
        .column(schema::big_integer_null("value_minor"));
    plan.create_table(tiers);
    index(
        plan,
        "promotions_tiers",
        "promotions_tiers_promotion_idx",
        &["tenant_id", "promotion_id"],
        false,
    );
    let mut gifts = child("promotions_gift_options");
    gifts = gifts
        .column(schema::uuid("variant_id"))
        .column(schema::big_integer_null("stock_limit"))
        .column(schema::big_integer("quantity_used"));
    plan.create_table(gifts);
    index(
        plan,
        "promotions_gift_options",
        "promotions_gift_options_unique",
        &["tenant_id", "promotion_id", "variant_id"],
        true,
    );
    // Giá / mức giảm theo biến thể của flash sale và món thưởng của `add_on`.
    let mut flash = child("promotions_flash_items");
    flash = flash
        .column(schema::uuid("variant_id"))
        .column(schema::big_integer_null("sale_price_minor"))
        .column(schema::integer_null("value_bp"))
        .column(schema::big_integer_null("quantity_limit"))
        .column(schema::big_integer("quantity_used"))
        .column(schema::big_integer_null("per_customer_quantity_limit"));
    plan.create_table(flash);
    index(
        plan,
        "promotions_flash_items",
        "promotions_flash_items_unique",
        &["tenant_id", "promotion_id", "variant_id"],
        true,
    );
    let mut funding = child("promotions_funding");
    funding = funding
        .column(schema::string_len("payer_kind", 24))
        .column(schema::uuid_null("payer_org_id"))
        .column(schema::integer("share_bp"));
    plan.create_table(funding);
    index(
        plan,
        "promotions_funding",
        "promotions_funding_promotion_idx",
        &["tenant_id", "promotion_id"],
        false,
    );
    let mut participations = child("promotions_participations");
    participations = participations
        .column(schema::uuid("seller_org_id"))
        .column(schema::string_len("status", 16))
        .column(schema::text("items"))
        .column(schema::uuid_null("reviewed_by"))
        .column(schema::timestamp_with_time_zone_null("reviewed_at"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(participations);
    index(
        plan,
        "promotions_participations",
        "promotions_participations_unique",
        &["tenant_id", "promotion_id", "seller_org_id"],
        true,
    );
}

/// Mã và voucher.
fn create_access(plan: &mut Plan) {
    // `code_key`: chữ hoa, bỏ khoảng trắng — unique trong khách quyết định trùng mã.
    let mut codes = child("promotions_codes");
    codes = codes
        .column(schema::string_len("code", 64))
        .column(schema::string_len("code_key", 64))
        .column(schema::string_len("purpose", 8))
        .column(schema::big_integer_null("usage_limit"))
        .column(schema::big_integer("usage_count"))
        .column(schema::timestamp_with_time_zone("created_at"));
    plan.create_table(codes);
    let t = "promotions_codes";
    index(plan, t, "promotions_codes_key_unique", &["tenant_id", "code_key"], true);
    index(plan, t, "promotions_codes_promotion_idx", &["tenant_id", "promotion_id", "id"], false);
    // Voucher: quyền dùng một lần trong ví của một tài khoản. `holder_user_id` NULL khi tài khoản
    // đã xoá (voucher đã dùng giữ cho chứng từ).
    let mut vouchers = child("promotions_vouchers");
    vouchers = vouchers
        .column(schema::uuid_null("holder_user_id"))
        .column(schema::string_len("status", 16))
        .column(schema::string_len("source", 24))
        .column(schema::string_len("source_ref", 200))
        .column(schema::timestamp_with_time_zone("valid_from"))
        .column(schema::timestamp_with_time_zone("expires_at"))
        .column(schema::timestamp_with_time_zone("issued_at"))
        .column(schema::uuid_null("used_order_id"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(vouchers);
    let t = "promotions_vouchers";
    index(
        plan,
        t,
        "promotions_vouchers_source_unique",
        &["tenant_id", "promotion_id", "holder_user_id", "source", "source_ref"],
        true,
    );
    index(
        plan,
        t,
        "promotions_vouchers_holder_idx",
        &["tenant_id", "holder_user_id", "status", "expires_at"],
        false,
    );
    index(plan, t, "promotions_vouchers_sweep_idx", &["status", "expires_at"], false);
    index(plan, t, "promotions_vouchers_expiry_idx", &["tenant_id", "status", "expires_at"], false);
}

/// Bộ đếm và lượt giữ.
fn create_counters(plan: &mut Plan) {
    // Lượt mỗi khoá người mua: `subject` rỗng = cả chương trình, `<variant_id>` = suất flash sale
    // của biến thể; `period_key` = `lifetime`, ngày, tuần (`2026-W47`) hay tháng (`2026-11`).
    let mut usage = child("promotions_customer_usage");
    usage = usage
        .column(schema::string_len("subject", 40))
        .column(schema::string_len("buyer_key", 128))
        .column(schema::string_len("period_key", 16))
        .column(schema::big_integer("used"));
    plan.create_table(usage);
    index(
        plan,
        "promotions_customer_usage",
        "promotions_customer_usage_unique",
        &["tenant_id", "promotion_id", "subject", "buyer_key", "period_key"],
        true,
    );
    let mut daily = child("promotions_daily_usage");
    daily = daily.column(schema::string_len("day", 10)).column(schema::big_integer("used"));
    plan.create_table(daily);
    index(
        plan,
        "promotions_daily_usage",
        "promotions_daily_usage_unique",
        &["tenant_id", "promotion_id", "day"],
        true,
    );
    // Lượt giữ của một đơn. `request_fingerprint`: dấu của giỏ gửi tới (gọi lại cùng đơn khác
    // giỏ → `reference_reused`); `fingerprint`: dấu của kết quả.
    let mut redemptions = table("promotions_redemptions");
    redemptions = redemptions
        .column(schema::uuid("order_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid_null("buyer_id"))
        .column(schema::string_len("status", 16))
        .column(schema::string_len("fingerprint", 64))
        .column(schema::string_len("request_fingerprint", 64))
        .column(schema::text("evaluation"))
        .column(schema::big_integer("total_discount_minor"))
        .column(schema::big_integer("order_value_minor"))
        .column(schema::string_len("currency", 3))
        .column(schema::string_len("day", 10))
        .column(schema::timestamp_with_time_zone_null("expires_at"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(redemptions);
    let t = "promotions_redemptions";
    index(plan, t, "promotions_redemptions_sweep_idx", &["status", "expires_at"], false);
    index(plan, t, "promotions_redemptions_order_unique", &["tenant_id", "order_id"], true);
    index(
        plan,
        t,
        "promotions_redemptions_expiry_idx",
        &["tenant_id", "status", "expires_at"],
        false,
    );
    // Mỗi bộ đếm một lần giữ đã cộng: trả lại đúng các dòng này.
    let mut holds = table("promotions_redemption_holds");
    holds = holds
        .column(schema::uuid("redemption_id"))
        .column(schema::string_len("counter", 16))
        .column(schema::string_len("counter_id", 200))
        .column(schema::big_integer("quantity"));
    plan.create_table(holds);
    index(
        plan,
        "promotions_redemption_holds",
        "promotions_redemption_holds_idx",
        &["tenant_id", "redemption_id"],
        false,
    );
    let mut stats = child("promotions_stats_daily");
    stats = stats
        .column(schema::string_len("day", 10))
        .column(schema::big_integer("redemptions"))
        .column(schema::big_integer("discount_minor"))
        .column(schema::big_integer("order_value_minor"))
        .column(schema::big_integer("platform_funded_minor"))
        .column(schema::big_integer("seller_funded_minor"));
    plan.create_table(stats);
    index(
        plan,
        "promotions_stats_daily",
        "promotions_stats_daily_unique",
        &["tenant_id", "promotion_id", "day"],
        true,
    );
    // Số phiên bản của bộ chương trình của khách: tăng trong cùng transaction với mọi lần đổi
    // chương trình; bộ nhớ `CompiledPromotions` nạp lại khi số đổi.
    plan.create_table(
        autoxide_kernel::migration::Table::new("promotions_revisions")
            .column(schema::uuid("tenant_id"))
            .column(schema::big_integer("revision"))
            .primary_key(["tenant_id"]),
    );
}

/// Lưu vết, thông báo theo nơi nhận, lời nhắc.
fn create_history(plan: &mut Plan) {
    // Chỉ thêm: mỗi lần đổi sau khi bật một dòng.
    let mut versions = child("promotions_versions");
    versions = versions
        .column(schema::integer("version"))
        .column(schema::string_len("action", 32))
        .column(schema::text("snapshot"))
        .column(schema::uuid_null("changed_by"))
        .column(schema::timestamp_with_time_zone("changed_at"));
    plan.create_table(versions);
    index(
        plan,
        "promotions_versions",
        "promotions_versions_unique",
        &["tenant_id", "promotion_id", "version"],
        true,
    );
    let mut notices = child("promotions_notices");
    notices = notices
        .column(schema::string_len("authority_code", 32))
        .column(schema::string_len("status", 16))
        .column(schema::string_len_null("reference", 100))
        .column(schema::timestamp_with_time_zone_null("submitted_at"))
        .column(schema::uuid_null("submitted_by"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(notices);
    index(
        plan,
        "promotions_notices",
        "promotions_notices_unique",
        &["tenant_id", "promotion_id", "authority_code"],
        true,
    );
    let mut reminders = child("promotions_reminders");
    reminders = reminders
        .column(schema::uuid("user_id"))
        .column(schema::string_len("channel", 16))
        .column(schema::uuid_null("consent_id"))
        .column(schema::timestamp_with_time_zone("remind_at"))
        .column(schema::timestamp_with_time_zone_null("sent_at"))
        .column(schema::timestamp_with_time_zone("created_at"));
    plan.create_table(reminders);
    let t = "promotions_reminders";
    index(plan, t, "promotions_reminders_unique", &["tenant_id", "promotion_id", "user_id"], true);
    index(plan, t, "promotions_reminders_due_idx", &["tenant_id", "sent_at", "remind_at"], false);
}

/// Dữ liệu luật dùng chung (mặt điều khiển, không `tenant_id`).
fn create_legal(plan: &mut Plan) {
    let plain =
        |name: &str| autoxide_kernel::migration::Table::new(name).column(schema::pk_uuid("id"));
    let mut packs = plain("promotions_legal_packs");
    packs = packs
        .column(schema::string_len("code", 32))
        .column(schema::big_integer("version"))
        .column(schema::string_len("checked_on", 10))
        .column(schema::text("source_note"))
        .column(schema::string_len("content_sha256", 64))
        .column(schema::timestamp_with_time_zone("imported_at"));
    plan.create_table(packs);
    index(
        plan,
        "promotions_legal_packs",
        "promotions_legal_packs_unique",
        &["code", "version"],
        true,
    );
    // Ngày hiệu lực là ngày theo giờ Việt Nam, chuỗi `YYYY-MM-DD`; `effective_to` không gồm.
    let mut limits = plain("promotions_legal_limits");
    limits = limits
        .column(schema::string_len("jurisdiction", 8))
        .column(schema::string_len("promotion_kind", 32))
        .column(schema::string_len("program_kind", 24))
        .column(schema::integer("max_bp"))
        .column(schema::integer_null("max_days_per_program"))
        .column(schema::integer_null("max_days_per_year"))
        .column(schema::string_len("effective_from", 10))
        .column(schema::string_len_null("effective_to", 10))
        .column(schema::text("legal_basis"))
        .column(schema::text("source_url"))
        .column(schema::text("note"))
        .column(schema::big_integer("pack_version"));
    plan.create_table(limits);
    index(
        plan,
        "promotions_legal_limits",
        "promotions_legal_limits_unique",
        &["jurisdiction", "promotion_kind", "program_kind", "effective_from"],
        true,
    );
    let mut rules = plain("promotions_notice_rules");
    rules = rules
        .column(schema::string_len("jurisdiction", 8))
        .column(schema::string_len("promotion_kind", 32))
        .column(schema::boolean("notice_required"))
        .column(schema::integer("days_before"))
        .column(schema::string_len("authority", 32))
        .column(schema::string_len("effective_from", 10))
        .column(schema::string_len_null("effective_to", 10))
        .column(schema::text("legal_basis"))
        .column(schema::text("note"))
        .column(schema::big_integer("pack_version"));
    plan.create_table(rules);
    index(
        plan,
        "promotions_notice_rules",
        "promotions_notice_rules_unique",
        &["jurisdiction", "promotion_kind", "effective_from"],
        true,
    );
}
