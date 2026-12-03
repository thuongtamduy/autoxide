//! Cột `claimed_payment_id` của `ledger_exceptions` (mục `resolving` nhớ thanh toán đang được ghi thu, để gọi lại hay
//! lịch `ledger.finish_resolving` hoàn tất đúng lệnh đã nhận mục), cột `claim_captured` (chính lệnh đó đã ghi thu), `claim_id` (mã của lần nhận mục) và
//! index cho lịch đó (quét mục `resolving` theo
//! `updated_at`, như `ledger_refunds_status_sweep_idx`). Chỉ thêm cột (nullable / có mặc định) và index: không phá
//! bản đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const TABLE: &str = "ledger_exceptions";
const INDEX: &str = "ledger_exceptions_status_sweep_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_exception_claims"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("claimed_payment_id")));
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::boolean("claim_captured").default(false)),
        );
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("claim_id")));
        plan.create_index(Index::new(INDEX).on(TABLE, ["status", "updated_at"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        plan.alter_table(Alter::table(TABLE).drop_column("claim_id"));
        plan.alter_table(Alter::table(TABLE).drop_column("claim_captured"));
        plan.alter_table(Alter::table(TABLE).drop_column("claimed_payment_id"));
    }
}
