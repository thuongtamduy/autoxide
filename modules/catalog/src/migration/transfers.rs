//! m0015: lần nhập / xuất CSV (`catalog_transfers`). Trạng thái chỉ đi một chiều:
//! `queued` → `running` → `succeeded` / `succeeded_with_errors` / `rejected` / `failed`.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateTransfers;

impl autoxide_kernel::migration::Migration for CreateTransfers {
    fn name(&self) -> &'static str {
        "m0015_transfers"
    }

    fn up(&self, plan: &mut Plan) {
        let mut transfers = table("catalog_transfers");
        transfers = transfers
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("status", 32))
            .column(schema::uuid_null("org_id"))
            .column(schema::string_len_null("file_key", 200))
            .column(schema::big_integer("total_rows"))
            .column(schema::big_integer("ok_rows"))
            // JSON: tối đa 1 000 lỗi theo dòng `{row, field, code, message}`.
            .column(schema::text("errors"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at"));
        plan.create_table(transfers);
        index(
            plan,
            "catalog_transfers",
            "catalog_transfers_created_idx",
            &["tenant_id", "created_at", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_transfers");
    }
}
