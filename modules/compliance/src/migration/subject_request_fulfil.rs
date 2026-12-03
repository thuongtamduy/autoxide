//! `m0025_subject_request_fulfil`: hạn thực hiện yêu cầu của chủ thể dữ liệu (LG-4b, NĐ 356/2025/NĐ-CP Điều 5 —
//! cần đối chiếu văn bản gốc).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

/// Cột `fulfil_due_at` (trống được: yêu cầu ghi trước bản này, hay quy tắc đang có hiệu lực không đặt hạn thực
/// hiện cho loại đó) và index `(tenant_id, status, fulfil_due_at)` cho bộ lọc "quá hạn".
pub(super) struct SubjectRequestFulfil;

const TABLE: &str = "compliance_subject_requests";
const INDEX: &str = "compliance_subject_requests_fulfil_idx";

impl autoxide_kernel::migration::Migration for SubjectRequestFulfil {
    fn name(&self) -> &'static str {
        "m0025_subject_request_fulfil"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::timestamp_with_time_zone_null("fulfil_due_at")),
        );
        super::index(plan, TABLE, INDEX, &["tenant_id", "status", "fulfil_due_at"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        plan.alter_table(Alter::table(TABLE).drop_column("fulfil_due_at"));
    }
}
