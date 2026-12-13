//! Gỡ hạn chế / phản đối đã hoàn tất (`POST /privacy/requests/{id}/lift`): ai gỡ, lúc nào, vì sao — dấu vết bên kiểm
//! soát phải giữ khi cho xử lý lại dữ liệu từng bị hạn chế. Trạng thái yêu cầu thành `lifted`. Cùng đợt:
//! `subject_deleted_at` — lúc tài khoản của chủ thể bị xoá (yêu cầu của họ không gỡ được nữa). Dòng có sẵn để trống.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_request_lift"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::timestamp_with_time_zone_null("lifted_at")),
        );
        plan.alter_table(
            Alter::table("privacy_request").add_column(schema::uuid_null("lifted_by")),
        );
        plan.alter_table(
            Alter::table("privacy_request").add_column(schema::text_null("lift_reason")),
        );
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::timestamp_with_time_zone_null("subject_deleted_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").drop_column("subject_deleted_at"));
        plan.alter_table(Alter::table("privacy_request").drop_column("lift_reason"));
        plan.alter_table(Alter::table("privacy_request").drop_column("lifted_by"));
        plan.alter_table(Alter::table("privacy_request").drop_column("lifted_at"));
    }
}
