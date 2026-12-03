//! Thẻ quà tặng và số dư cửa hàng của `customers` (bước 47 mục 4) — TẮT mặc định. Chỉ lưu băm của mã thẻ và 4 ký tự cuối.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 4] = [
    "customers_stored_value_holds",
    "customers_stored_value_entries",
    "customers_store_credits",
    "customers_gift_cards",
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_stored_value"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_gift_cards")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Nhánh dùng được thẻ; NULL = mọi cửa hàng của khách.
                .column(schema::uuid_null("org_scope"))
                .column(schema::string_len("code_hash", 64))
                .column(schema::string_len("code_last4", 4))
                .column(schema::big_integer("initial_minor"))
                .column(schema::big_integer("balance_minor"))
                .column(schema::string_len("currency", 3))
                // `active/void/expired`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::uuid_null("owner_profile_id"))
                .column(schema::string_len("issued_reference", 200))
                .column(schema::uuid_null("issued_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let cards = "customers_gift_cards";
        index(plan, cards, "customers_gift_cards_code", &["tenant_id", "code_hash"], true);
        index(plan, cards, "customers_gift_cards_issued", &["tenant_id", "issued_reference"], true);
        index(plan, cards, "customers_gift_cards_owner", &["tenant_id", "owner_profile_id"], false);
        index(
            plan,
            cards,
            "customers_gift_cards_expiry",
            &["tenant_id", "status", "expires_at"],
            false,
        );
        plan.create_table(
            Table::new("customers_store_credits")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::big_integer("balance_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "profile_id"]),
        );
        plan.create_table(
            Table::new("customers_stored_value_entries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // `gift_card` hay `store_credit`.
                .column(schema::string_len("instrument", 16))
                .column(schema::uuid("instrument_id"))
                // `issue/hold/redeem/release/void/expire/adjust`.
                .column(schema::string_len("kind", 16))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::string_len("reference", 200))
                .column(schema::string_len_null("reason", 500))
                .column(schema::uuid_null("actor_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let entries = "customers_stored_value_entries";
        index(
            plan,
            entries,
            "customers_sv_entries_ref",
            &["tenant_id", "instrument", "instrument_id", "reference", "kind"],
            true,
        );
        index(
            plan,
            entries,
            "customers_sv_entries_instrument",
            &["tenant_id", "instrument", "instrument_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("customers_stored_value_holds")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("reference", 200))
                .column(schema::string_len("instrument", 16))
                .column(schema::uuid("instrument_id"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("currency", 3))
                // `held/confirmed/released`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "reference", "instrument"]),
        );
        index(
            plan,
            "customers_stored_value_holds",
            "customers_sv_holds_due",
            &["tenant_id", "status", "expires_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
