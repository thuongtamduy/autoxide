//! Bằng chứng đã thực hiện yêu cầu xoá (`privacy_request.evidence`, JSON): event xoá tài khoản đã đóng yêu cầu, hay
//! nhân sự xác nhận đã xoá kèm kết quả kiểm bản xuất dữ liệu lúc đóng (module nào còn giữ bao nhiêu mục). Bên kiểm soát
//! phải chứng minh đã làm đúng (Luật 91/2025/QH15 Điều 4 khoản 1, 5); trước đây đóng `completed` không ghi gì để kiểm.
//! Dòng có sẵn để trống: không biết đã đóng theo đường nào.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_request_evidence"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").add_column(schema::text_null("evidence")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").drop_column("evidence"));
    }
}
