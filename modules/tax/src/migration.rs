//! Migration của module `tax`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm migration mới
//! vào cuối [`all`].
//!
//! `tax_packs`, `tax_jurisdictions`, `tax_categories`, `tax_rates`, `tax_withholding_rates`,
//! `tax_rules` là bảng **mặt điều khiển**: dữ liệu luật dùng chung mọi khách. `tax_profiles`
//! là bảng cấp khách hàng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

mod m0007_profile_tax_resident;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateTax),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "tax"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "tax"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("tax")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "tax"),
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "tax"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("tax")],
        ),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "tax",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Cư trú thuế của hồ sơ: mức giảm khấu trừ thay chỉ cho người cư trú.
        Box::new(m0007_profile_tax_resident::Migration),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateTax;

const TABLES: [&str; 7] = [
    "tax_profiles",
    "tax_rules",
    "tax_withholding_rates",
    "tax_rates",
    "tax_categories",
    "tax_jurisdictions",
    "tax_packs",
];

impl autoxide_kernel::migration::Migration for CreateTax {
    fn name(&self) -> &'static str {
        "m0001_create_tax"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("tax_packs")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("code", 32))
                .column(schema::big_integer("version"))
                .column(schema::string_len("checked_on", 10))
                .column(schema::text("source_note"))
                .column(schema::string_len("content_sha256", 64))
                .column(schema::uuid_null("imported_by"))
                .column(schema::timestamp_with_time_zone("imported_at")),
        );
        index(plan, "tax_packs", "tax_packs_code_version_unique", &["code", "version"], true);
        plan.create_table(
            Table::new("tax_jurisdictions")
                .column(schema::string_len("code", 8).primary_key())
                .column(schema::string_len("name", 200))
                .column(schema::string_len("default_currency", 3))
                .column(schema::string_len("pack_code", 32))
                .column(schema::big_integer("pack_version")),
        );
        plan.create_table(
            Table::new("tax_categories")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("code", 64))
                .column(schema::string_len("name_en", 200))
                .column(schema::string_len("name_vi", 200))
                .column(schema::string_len("tax_kind", 16))
                .column(schema::big_integer("pack_version")),
        );
        index(
            plan,
            "tax_categories",
            "tax_categories_code_unique",
            &["jurisdiction", "code"],
            true,
        );
        plan.create_table(
            Table::new("tax_rates")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("category_code", 64))
                .column(schema::string_len("tax_kind", 16))
                .column(schema::string_len("basis", 16))
                .column(schema::string_len("rate_percent", 32))
                .column(schema::big_integer_null("per_unit_minor"))
                .column(schema::string_len_null("per_unit_currency", 3))
                .column(schema::integer("stage"))
                .column(schema::string_len("effective_from", 10))
                .column(schema::string_len_null("effective_to", 10))
                .column(schema::text("legal_basis"))
                .column(schema::big_integer("pack_version")),
        );
        index(
            plan,
            "tax_rates",
            "tax_rates_lookup_idx",
            &["jurisdiction", "category_code", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("tax_withholding_rates")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("payer_kind", 32))
                .column(schema::string_len("payee_regime", 32))
                .column(schema::string_len("business_line", 32))
                .column(schema::string_len("tax_kind", 16))
                .column(schema::string_len("rate_percent", 32))
                .column(schema::big_integer_null("threshold_minor"))
                .column(schema::string_len_null("threshold_currency", 3))
                .column(schema::string_len("effective_from", 10))
                .column(schema::string_len_null("effective_to", 10))
                .column(schema::text("legal_basis"))
                .column(schema::big_integer("pack_version")),
        );
        index(
            plan,
            "tax_withholding_rates",
            "tax_withholding_rates_lookup_idx",
            &["jurisdiction", "payer_kind", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("tax_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("code", 64))
                .column(schema::text("value"))
                .column(schema::string_len("effective_from", 10))
                .column(schema::string_len_null("effective_to", 10))
                .column(schema::text("legal_basis"))
                .column(schema::big_integer("pack_version")),
        );
        index(
            plan,
            "tax_rules",
            "tax_rules_lookup_idx",
            &["jurisdiction", "code", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("tax_profiles")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len_null("tax_code", 14))
                .column(schema::string_len("regime", 16))
                .column(schema::text("business_lines"))
                .column(schema::big_integer_null("annual_revenue_minor"))
                .column(schema::string_len_null("annual_revenue_currency", 3))
                .column(schema::string_len_null("legal_name", 200))
                .column(schema::text_null("address"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
