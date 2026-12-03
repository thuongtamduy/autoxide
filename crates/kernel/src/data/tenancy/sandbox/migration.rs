//! Sandbox columns of `kernel_tenants` (control plane; every database has the same schema).

use crate::migration::prelude::*;
use crate::migration::{Alter, Index, Plan};

pub(crate) struct AddSandbox;

const TABLE: &str = "kernel_tenants";

impl crate::migration::Migration for AddSandbox {
    fn name(&self) -> &'static str {
        "m0037_tenant_sandbox"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ nhận một cột mỗi câu `ALTER TABLE`.
        let columns = [
            // Dòng cũ nhận `production`.
            schema::string_len("kind", 16).default("production").to_owned(),
            schema::uuid_null("sandbox_of"),
            schema::timestamp_with_time_zone_null("sandbox_expires_at"),
            schema::text_null("sandbox_options"),
        ];
        for column in columns {
            plan.alter_table(Alter::table(TABLE).add_column(column));
        }
        plan.create_index(Index::new("kernel_tenants_sandbox_of_idx").on(TABLE, ["sandbox_of"]));
        plan.create_index(
            Index::new("kernel_tenants_sandbox_expiry_idx")
                .on(TABLE, ["kind", "sandbox_expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for index in ["kernel_tenants_sandbox_expiry_idx", "kernel_tenants_sandbox_of_idx"] {
            plan.drop_index(index, TABLE);
        }
        for column in ["sandbox_options", "sandbox_expires_at", "sandbox_of", "kind"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
