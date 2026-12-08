//! `m0028_kyc_pending_index`: index cho job hỏi lại lượt KYC còn `pending` (`kyc/reconcile.rs`). Job quét theo trạng
//! rồi thời điểm tạo, qua mọi khách, nên cột đầu là `status` (không phải `tenant_id` như các index khác).

use autoxide_kernel::migration::Plan;

pub(super) struct KycPendingIndex;

const NAME: &str = "compliance_kyc_attempts_pending_sweep_idx";
const TABLE: &str = "compliance_kyc_attempts";

impl autoxide_kernel::migration::Migration for KycPendingIndex {
    fn name(&self) -> &'static str {
        "m0028_kyc_pending_index"
    }

    fn up(&self, plan: &mut Plan) {
        super::index(plan, TABLE, NAME, &["status", "created_at", "id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
    }
}
