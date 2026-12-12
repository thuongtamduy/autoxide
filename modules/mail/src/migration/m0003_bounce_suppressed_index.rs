//! Index cho `GET /mail/bounces?suppressed=`: danh sách lọc `suppressed_at IS [NOT] NULL` rồi sắp theo `id` (keyset).
//! Index cũ `(tenant_id, id)` buộc đọc qua mọi dòng của khách để lọc. Index một phần (partial index — chỉ gồm dòng
//! thoả điều kiện) theo `(tenant_id, id)` khớp đủ lọc + sắp + id cho cả hai giá trị; chạy trên cả SQLite và Postgres.
//! Index `(tenant_id, suppressed_at, id)` thì không: với `IS NOT NULL` các dòng xếp theo `suppressed_at` trước, phải sắp lại.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "mail_bounces";
const SUPPRESSED: &str = "mail_bounces_suppressed_idx";
const NOT_SUPPRESSED: &str = "mail_bounces_not_suppressed_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_bounce_suppressed_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(SUPPRESSED)
                .on(TABLE, ["tenant_id", "id"])
                .filter("\"suppressed_at\" IS NOT NULL"),
        );
        plan.create_index(
            Index::new(NOT_SUPPRESSED)
                .on(TABLE, ["tenant_id", "id"])
                .filter("\"suppressed_at\" IS NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NOT_SUPPRESSED, TABLE);
        plan.drop_index(SUPPRESSED, TABLE);
    }
}
