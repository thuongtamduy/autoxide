//! Index cho lịch `ledger.retry_refunds`: quét lượt hoàn `pending` theo `updated_at`, như
//! `ledger_payouts_status_sweep_idx` của lịch `ledger.check_payouts`. Chỉ thêm index: không phá bản đang chạy.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_refund_retry_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("ledger_refunds_status_sweep_idx")
                .on("ledger_refunds", ["status", "updated_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("ledger_refunds_status_sweep_idx", "ledger_refunds");
    }
}
