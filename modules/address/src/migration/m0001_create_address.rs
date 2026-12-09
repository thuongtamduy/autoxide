//! The one migration of module `address`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "address";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_address"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["address_unit", "address_dataset"] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("address_dataset")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("country", 2))
            .column(schema::string_len("effective_from", 10))
            .column(schema::string_len("title", 300))
            .column(schema::text("source_url"))
            .column(schema::string_len("retrieved_on", 10))
            .column(schema::string_len("sha256", 64).unique_key())
            .column(schema::integer("province_count"))
            .column(schema::integer("commune_count"))
            .column(schema::timestamp_with_time_zone("imported_at")),
    );
    plan.create_table(
        Table::new("address_unit")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("country", 2))
            .column(schema::integer("level"))
            .column(schema::string_len("code", 10))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("name_folded", 200))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len_null("parent_code", 10))
            .column(schema::string_len("valid_from", 10))
            .column(schema::string_len_null("valid_to", 10))
            .column(schema::uuid("dataset_id")),
    );
    plan.create_index(
        Index::unique("address_unit_code_unique")
            .on("address_unit", ["country", "code", "valid_from"]),
    );
    plan.create_index(
        Index::new("address_unit_name_idx").on("address_unit", ["country", "name_folded"]),
    );
    plan.create_index(
        Index::new("address_unit_page_idx").on("address_unit", ["country", "level", "code", "id"]),
    );
    plan.create_index(
        Index::new("address_unit_parent_idx")
            .on("address_unit", ["country", "level", "parent_code", "valid_to"]),
    );
    plan.create_index(
        Index::new("address_unit_parent_page_idx")
            .on("address_unit", ["country", "level", "parent_code", "code", "id"]),
    );
}
