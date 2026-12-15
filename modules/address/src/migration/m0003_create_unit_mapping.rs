//! Tables of the conversion from old administrative units (before the 2025 reorganisation) to new ones: the imported
//! files (`address_mapping_set`) and one row per (old unit, new unit) pair (`address_unit_mapping`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_create_unit_mapping"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("address_mapping_set")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("country", 2))
                .column(schema::string_len("effective_from", 10))
                .column(schema::string_len("title", 300))
                .column(schema::text("source_url"))
                .column(schema::string_len("source_sha256", 64))
                .column(schema::string_len("retrieved_on", 10))
                .column(schema::string_len("sha256", 64).unique_key())
                .column(schema::integer("row_count"))
                .column(schema::timestamp_with_time_zone("imported_at")),
        );
        plan.create_table(
            Table::new("address_unit_mapping")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("country", 2))
                // Position in the source file: a stable natural order for keyset paging.
                .column(schema::integer("seq"))
                .column(schema::string_len("old_province_code", 10))
                .column(schema::string_len("old_province_name", 200))
                .column(schema::string_len("old_district_code", 10))
                .column(schema::string_len("old_district_name", 200))
                .column(schema::string_len_null("old_commune_code", 10))
                .column(schema::string_len_null("old_commune_name", 200))
                .column(schema::string_len("new_province_code", 10))
                .column(schema::string_len("new_commune_code", 10))
                .column(schema::string_len("new_commune_name", 200))
                .column(schema::string_len("portion", 16))
                .column(schema::string_len("note", 300))
                .column(schema::uuid("set_id")),
        );
        for (name, column) in [
            ("address_unit_mapping_page_idx", None),
            ("address_unit_mapping_old_commune_idx", Some("old_commune_code")),
            ("address_unit_mapping_old_district_idx", Some("old_district_code")),
            ("address_unit_mapping_old_province_idx", Some("old_province_code")),
            ("address_unit_mapping_new_commune_idx", Some("new_commune_code")),
        ] {
            // Filter column, then the natural order `(seq, id)`: a filtered keyset page needs no sort.
            let columns: Vec<&str> = match column {
                Some(column) => vec!["country", column, "seq", "id"],
                None => vec!["country", "seq", "id"],
            };
            plan.create_index(Index::new(name).on("address_unit_mapping", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["address_unit_mapping", "address_mapping_set"] {
            plan.drop_table(table);
        }
    }
}
