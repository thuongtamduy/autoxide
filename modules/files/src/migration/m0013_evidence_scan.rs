//! The virus scan a piece of evidence waits for (`evidence/scan.rs`): `files_evidence.scan_id`, the `scan_id` of the job that
//! may open it. `NULL`: no job is known to come, so the hourly sweep asks for a scan of the rows that still wait. Read with the
//! row: no index is needed.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_evidence_scan"
    }

    // Cột cho phép NULL, không giá trị mặc định: cả hai database thêm cột tại chỗ. Dòng cũ còn chờ quét mang NULL, nên lượt dọn kế tiếp xếp
    // cho nó một lần quét có mã; không cần điền gì ở đây.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_evidence").add_column(schema::uuid_null("scan_id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_evidence").drop_column("scan_id"));
    }
}
