//! Migration của module `plans`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm migration mới
//! vào cuối [`all`].
//!
//! Mọi bảng `plans_*` là bảng **mặt điều khiển**: chỉ có dữ liệu ở database điều khiển,
//! cùng chỗ với sổ khách hàng. Bảng theo khách có cột `tenant_id` và mọi unique / index bắt đầu
//! bằng nó, nhưng không theo luật `tenant_id` của bảng cấp khách hàng (khai ở
//! `Manifest::control_plane_tables`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};

mod m0015_create_store;
mod m0016_list_indexes;
mod m0017_billing_period_payment;
mod m0018_created_tenant;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreatePlans),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "plans"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "plans"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("plans")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "plans"),
        Box::new(CreateUsage),
        autoxide_kernel::job::jobs_migration("m0006_create_jobs", "plans"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0007_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("plans")],
        ),
        Box::new(CreateBillingPeriods),
        Box::new(CreateBillingProfiles),
        Box::new(CreateProvisionings),
        Box::new(CreateSignups),
        // Bảng `plans_throttle` và `plans_antispam_nonces`: chống spam cho đăng ký công khai.
        autoxide_kernel::unstable::throttle::throttle_migration("m0012_create_throttle", "plans"),
        autoxide_kernel::unstable::antispam::antispam_migration(
            "m0013_create_antispam_nonces",
            "plans",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0014_tenancy_signup_helpers",
            vec![
                autoxide_kernel::unstable::throttle::tenant_table("plans"),
                autoxide_kernel::unstable::antispam::tenant_table("plans"),
            ],
        ),
        // Mua trong ứng dụng qua App Store / Google Play (bước 69 P4).
        Box::new(m0015_create_store::Migration),
        // Index cho danh sách có phân trang (bước 70 P9).
        Box::new(m0016_list_indexes::Migration),
        // Id lượt thu đã trả kỳ.
        Box::new(m0017_billing_period_payment::Migration),
        // Cột khách vừa tạo của hàng đợi đăng ký / cấp phát: `tenant_id` → `created_tenant_id`.
        Box::new(m0018_created_tenant::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "plans",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}

/// Tạo index `name` trên `table`.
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

/// Gói, giá, thuê bao, gói thêm, ghi đè (bước 35 phần B).
struct CreatePlans;

impl autoxide_kernel::migration::Migration for CreatePlans {
    fn name(&self) -> &'static str {
        "m0001_create_plans"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("plans_plan")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("code", 64))
                .column(schema::string_len("name", 200))
                .column(schema::text("description"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("status", 16))
                .column(schema::boolean("is_default"))
                .column(schema::integer("trial_days"))
                .column(schema::integer("grace_days"))
                .column(schema::integer("suspend_days"))
                .column(schema::integer("retention_days"))
                .column(schema::integer("renewal_lead_days"))
                .column(schema::string_len("placement", 16))
                .column(schema::boolean("requires_kyc"))
                .column(schema::boolean("sample_data"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "plans_plan", "plans_plan_code_unique", &["code"], true);
        for (table, column, size) in
            [("plans_plan_module", "module", 64), ("plans_plan_feature", "feature", 128)]
        {
            plan.create_table(
                Table::new(table)
                    .column(schema::uuid("plan_id"))
                    .column(schema::string_len(column, size))
                    .primary_key(["plan_id", column]),
            );
        }
        plan.create_table(
            Table::new("plans_plan_limit")
                .column(schema::uuid("plan_id"))
                .column(schema::string_len("limit_key", 128))
                .column(schema::big_integer_null("max_value"))
                .primary_key(["plan_id", "limit_key"]),
        );
        plan.create_table(
            Table::new("plans_price")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("plan_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("interval", 16))
                .column(schema::integer("interval_count"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::string_len_null("limit_key", 128))
                .column(schema::big_integer("included"))
                .column(schema::string_len_null("tax_category", 64))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(plan, "plans_price", "plans_price_plan_idx", &["plan_id"], false);
        plan.create_table(
            Table::new("plans_subscription")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("plan_id"))
                .column(schema::uuid_null("price_id"))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("current_period_start"))
                .column(schema::timestamp_with_time_zone("current_period_end"))
                .column(schema::timestamp_with_time_zone_null("trial_ends_at"))
                .column(schema::timestamp_with_time_zone_null("grace_ends_at"))
                .column(schema::timestamp_with_time_zone_null("suspended_at"))
                .column(schema::timestamp_with_time_zone_null("canceled_at"))
                .column(schema::timestamp_with_time_zone_null("delete_after"))
                .column(schema::boolean("cancel_at_period_end"))
                .column(schema::uuid_null("scheduled_plan_id"))
                .column(schema::uuid_null("scheduled_price_id"))
                .column(schema::boolean("trial_used"))
                .column(schema::string_len_null("billing_email", 254))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "plans_subscription", "plans_subscription_tenant_unique", &["tenant_id"], true);
        index(
            plan,
            "plans_subscription",
            "plans_subscription_due_idx",
            &["status", "current_period_end"],
            false,
        );
        plan.create_table(
            Table::new("plans_subscription_addon")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("plan_id"))
                .column(schema::integer("quantity"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "plan_id"]),
        );
        plan.create_table(
            Table::new("plans_override")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("key", 128))
                .column(schema::boolean_null("enabled"))
                .column(schema::big_integer_null("max_value"))
                .column(schema::string_len("reason", 500))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "plans_override",
            "plans_override_key_unique",
            &["tenant_id", "kind", "key"],
            true,
        );
        // Một dòng cố định: khoá dòng này khi đổi gói mặc định, hai request không cùng đặt hai gói.
        plan.create_table(
            Table::new("plans_settings")
                .column(schema::integer("id").primary_key())
                .column(schema::timestamp_with_time_zone_null("updated_at")),
        );
        plan.sql("INSERT INTO plans_settings (id) VALUES (1)");
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "plans_settings",
            "plans_override",
            "plans_subscription_addon",
            "plans_subscription",
            "plans_price",
            "plans_plan_limit",
            "plans_plan_feature",
            "plans_plan_module",
            "plans_plan",
        ] {
            plan.drop_table(table);
        }
    }
}

/// Lượng dùng, chỗ giữ, sổ lượng dùng theo kỳ (bước 35 phần D).
struct CreateUsage;

impl autoxide_kernel::migration::Migration for CreateUsage {
    fn name(&self) -> &'static str {
        "m0005_create_usage"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_usage")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("limit_key", 128))
                // `0000-00-00` cho hạn mức `count` / `amount`; ngày đầu kỳ cho `metered`.
                .column(schema::string_len("period_start", 10))
                .column(schema::big_integer("used"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "limit_key", "period_start"]),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_reservation")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("limit_key", 128))
                .column(schema::string_len("reference", 200))
                .column(schema::big_integer("amount"))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "plans_reservation",
            "plans_reservation_reference_unique",
            &["tenant_id", "limit_key", "reference"],
            true,
        );
        index(
            plan,
            "plans_reservation",
            "plans_reservation_due_idx",
            &["status", "expires_at"],
            false,
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_usage_record")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("limit_key", 128))
                .column(schema::string_len("period_start", 10))
                .column(schema::big_integer("quantity"))
                .column(schema::string_len("reference", 200))
                .column(schema::timestamp_with_time_zone("recorded_at")),
        );
        index(
            plan,
            "plans_usage_record",
            "plans_usage_record_reference_unique",
            &["tenant_id", "limit_key", "reference"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["plans_usage_record", "plans_reservation", "plans_usage"] {
            plan.drop_table(table);
        }
    }
}

/// Kỳ thanh toán của thuê bao (bước 35 phần E; cột hoá đơn / cổng thanh toán dùng ở mục 4).
struct CreateBillingPeriods;

impl autoxide_kernel::migration::Migration for CreateBillingPeriods {
    fn name(&self) -> &'static str {
        "m0008_create_billing_periods"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_billing_period")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("subscription_id"))
                // `initial`, `renewal`, `proration`, `metered`.
                .column(schema::string_len("kind", 16))
                .column(schema::uuid("plan_id"))
                .column(schema::uuid_null("price_id"))
                .column(schema::timestamp_with_time_zone("period_start"))
                .column(schema::timestamp_with_time_zone("period_end"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("amount_currency", 3))
                .column(schema::string_len("reference", 200))
                .column(schema::uuid_null("invoice_id"))
                .column(schema::string_len_null("invoice_number", 64))
                // `open`, `paid`, `void`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("due_at"))
                .column(schema::timestamp_with_time_zone_null("paid_at"))
                .column(schema::string_len_null("provider_reference", 200))
                // Mốc nhắc đã gửi (JSON), để không gửi trùng.
                .column(schema::text("reminders"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "plans_billing_period",
            "plans_billing_period_reference_unique",
            &["tenant_id", "reference"],
            true,
        );
        index(
            plan,
            "plans_billing_period",
            "plans_billing_period_due_idx",
            &["status", "due_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("plans_billing_period");
    }
}

/// Hồ sơ xuất hoá đơn của khách (bước 35 mục 4); địa chỉ theo quy ước `address_*` của `address`.
struct CreateBillingProfiles;

impl autoxide_kernel::migration::Migration for CreateBillingProfiles {
    fn name(&self) -> &'static str {
        "m0009_create_billing_profiles"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_billing_profile")
                .column(schema::pk_uuid("tenant_id"))
                .column(schema::string_len("legal_name", 200))
                .column(schema::string_len_null("tax_code", 14))
                .column(schema::string_len("email", 254))
                .column(schema::string_len_null("phone", 20))
                .column(schema::string_len_null("address_country", 2))
                .column(schema::string_len_null("address_province_code", 10))
                .column(schema::string_len_null("address_province_name", 200))
                .column(schema::string_len_null("address_commune_code", 10))
                .column(schema::string_len_null("address_commune_name", 200))
                .column(schema::string_len_null("address_line", 300))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("plans_billing_profile");
    }
}

/// Lượt cấp phát khách mới theo gói (bước 35 mục 5).
struct CreateProvisionings;

impl autoxide_kernel::migration::Migration for CreateProvisionings {
    fn name(&self) -> &'static str {
        "m0010_create_provisionings"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_provisioning")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid_null("tenant_id"))
                .column(schema::string_len("slug", 63))
                .column(schema::string_len("tenant_name", 200))
                .column(schema::uuid_null("parent_tenant_id"))
                .column(schema::uuid("plan_id"))
                .column(schema::uuid_null("price_id"))
                .column(schema::string_len_null("placement", 63))
                .column(schema::string_len("admin_email", 254))
                .column(schema::string_len_null("admin_name", 200))
                .column(schema::boolean("sample_data"))
                .column(schema::boolean("trial"))
                // `created`, `tenant_created`, `subscribed`, `seeded`, `invited`, `done`.
                .column(schema::string_len("step", 16))
                // `pending`, `running`, `failed`, `done`.
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("error_code", 100))
                .column(schema::text_null("error"))
                .column(schema::text("steps"))
                .column(schema::uuid_null("requested_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "plans_provisioning", "plans_provisioning_slug_unique", &["slug"], true);
        index(
            plan,
            "plans_provisioning",
            "plans_provisioning_status_idx",
            &["status", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("plans_provisioning");
    }
}

/// Khách tự đăng ký (bước 35 mục 5): cờ `self_signup` của gói và bảng `plans_signup`.
struct CreateSignups;

impl autoxide_kernel::migration::Migration for CreateSignups {
    fn name(&self) -> &'static str {
        "m0011_create_signups"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("plans_plan").add_column(schema::boolean("self_signup").default(false)),
        );
        plan.create_table(
            autoxide_kernel::migration::Table::new("plans_signup")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("email", 254))
                .column(schema::string_len_null("admin_name", 200))
                .column(schema::string_len("tenant_name", 200))
                .column(schema::string_len("slug", 63))
                .column(schema::uuid("plan_id"))
                .column(schema::uuid_null("price_id"))
                // `individual`, `household_business`, `organization` (định danh khi gói cần).
                .column(schema::string_len("party_type", 32))
                .column(schema::string_len_null("locale", 16))
                // `pending_email`, `awaiting_kyc`, `provisioning`, `completed`, `rejected`,
                // `expired`.
                .column(schema::string_len("status", 16))
                // SHA-256 của token trong mail; token thật không lưu.
                .column(schema::string_len("token_hash", 64))
                // JSON: phiên bản văn bản pháp lý đã chấp nhận lúc xác nhận email.
                .column(schema::text_null("terms"))
                .column(schema::uuid_null("kyc_profile_id"))
                .column(schema::uuid_null("provisioning_id"))
                .column(schema::uuid_null("tenant_id"))
                .column(schema::string_len_null("reason", 100))
                .column(schema::timestamp_with_time_zone_null("confirmed_at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "plans_signup", "plans_signup_token_unique", &["token_hash"], true);
        index(plan, "plans_signup", "plans_signup_email_idx", &["email", "status"], false);
        index(plan, "plans_signup", "plans_signup_status_idx", &["status", "expires_at"], false);
        index(plan, "plans_signup", "plans_signup_list_idx", &["status", "id"], false);
        index(plan, "plans_signup", "plans_signup_provisioning_idx", &["provisioning_id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("plans_signup");
        plan.alter_table(Alter::table("plans_plan").drop_column("self_signup"));
    }
}
